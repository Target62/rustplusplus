/**
 * A tiny, strict runtime schema DSL for tests. Each schema carries its TypeScript type, so
 * `contracts.test.ts` can assert at compile time that a schema describes exactly the hand-mirrored
 * contract type, and at run time that the JSON serialized by the Rust types matches it (no
 * missing keys, no unknown keys, right literal values).
 */

export interface Schema<T> {
  /** Phantom (covariant): carries T for type inference only. */
  readonly __type: () => T | undefined;
  readonly optional: boolean;
  validate(value: unknown, path: string): string[];
}

export type Infer<S> = S extends Schema<infer T> ? T : never;

function schema<T>(
  validate: (value: unknown, path: string) => string[],
  optional = false,
): Schema<T> {
  return { __type: () => undefined, optional, validate };
}

const describe = (v: unknown) => (v === null ? 'null' : Array.isArray(v) ? 'array' : typeof v);

export const str = schema<string>((v, p) =>
  typeof v === 'string' ? [] : [`${p}: expected string, got ${describe(v)}`],
);

export const num = schema<number>((v, p) =>
  typeof v === 'number' && Number.isFinite(v) ? [] : [`${p}: expected number, got ${describe(v)}`],
);

export const int = schema<number>((v, p) =>
  typeof v === 'number' && Number.isInteger(v) ? [] : [`${p}: expected integer, got ${String(v)}`],
);

export const bool = schema<boolean>((v, p) =>
  typeof v === 'boolean' ? [] : [`${p}: expected boolean, got ${describe(v)}`],
);

export function lit<const T extends readonly string[]>(...values: T): Schema<T[number]> {
  return schema((v, p) =>
    typeof v === 'string' && values.includes(v)
      ? []
      : [`${p}: expected one of ${values.join('|')}, got ${JSON.stringify(v)}`],
  );
}

export function nullable<T>(inner: Schema<T>): Schema<T | null> {
  return schema((v, p) => (v === null ? [] : inner.validate(v, p)));
}

export function arr<T>(inner: Schema<T>): Schema<T[]> {
  return schema((v, p) =>
    Array.isArray(v)
      ? v.flatMap((item, i) => inner.validate(item, `${p}[${i}]`))
      : [`${p}: expected array, got ${describe(v)}`],
  );
}

/** Marks an object key as optional (`key?: T`, serde `skip_serializing_if`). */
export function opt<T>(inner: Schema<T>): Schema<T> & { readonly optional: true } {
  return { ...inner, optional: true as const };
}

type Shape = Record<string, Schema<unknown>>;
type OptionalKeys<S extends Shape> = {
  [K in keyof S]: S[K] extends { readonly optional: true } ? K : never;
}[keyof S];
type RequiredKeys<S extends Shape> = Exclude<keyof S, OptionalKeys<S>>;
type Flatten<T> = { [K in keyof T]: T[K] };
export type InferShape<S extends Shape> = Flatten<
  { [K in RequiredKeys<S>]: Infer<S[K]> } & { [K in OptionalKeys<S>]?: Infer<S[K]> }
>;

/** A closed object: every required key present, no unknown keys. */
export function obj<S extends Shape>(shape: S): Schema<InferShape<S>> {
  return schema((v, p) => {
    if (typeof v !== 'object' || v === null || Array.isArray(v))
      return [`${p}: expected object, got ${describe(v)}`];
    const record = v as Record<string, unknown>;
    const errors: string[] = [];
    for (const [key, s] of Object.entries(shape)) {
      if (!(key in record)) {
        if (!s.optional) errors.push(`${p}.${key}: missing`);
        continue;
      }
      errors.push(...s.validate(record[key], `${p}.${key}`));
    }
    for (const key of Object.keys(record)) {
      if (!(key in shape)) errors.push(`${p}.${key}: unknown key`);
    }
    return errors;
  });
}

/** Internally tagged enum (`#[serde(tag = "type")]`): dispatch on `type`. */
export function tagged<const V extends Record<string, Shape>>(
  variants: V,
): Schema<{ [K in keyof V]: Flatten<{ type: K } & InferShape<V[K]>> }[keyof V]> {
  return schema((v, p) => {
    if (typeof v !== 'object' || v === null)
      return [`${p}: expected tagged object, got ${describe(v)}`];
    const tag = (v as { type?: unknown }).type;
    if (typeof tag !== 'string' || !(tag in variants))
      return [`${p}.type: unknown variant ${JSON.stringify(tag)}`];
    const shape = variants[tag];
    if (!shape) return [`${p}.type: unknown variant ${tag}`];
    return obj({ type: lit(tag), ...shape }).validate(v, p);
  });
}

/** Internally tagged enum with a custom tag key (`#[serde(tag = "state")]`). */
export function taggedOn<const K extends string, const V extends Record<string, Shape>>(
  key: K,
  variants: V,
): Schema<{ [T in keyof V]: Flatten<{ [P in K]: T } & InferShape<V[T]>> }[keyof V]> {
  return schema((v, p) => {
    if (typeof v !== 'object' || v === null)
      return [`${p}: expected tagged object, got ${describe(v)}`];
    const tag = (v as Record<string, unknown>)[key];
    if (typeof tag !== 'string' || !(tag in variants))
      return [`${p}.${key}: unknown variant ${JSON.stringify(tag)}`];
    const shape = variants[tag];
    if (!shape) return [`${p}.${key}: unknown variant ${tag}`];
    return obj({ [key]: lit(tag), ...shape }).validate(v, p);
  });
}

/** Mutual assignability: the schema type and the contract type describe the same values. */
export type Same<A, B> = [A] extends [B] ? ([B] extends [A] ? true : false) : false;
