/// <reference types="vite/client" />

/** Build-time constant: true only for `vite --mode fixtures` (dev fixture adapter). */
declare const __FIXTURES__: boolean;

interface ImportMetaEnv {
  /** Backend origin, e.g. `https://api.example.com`. Empty = same origin (served under /admin). */
  readonly VITE_API_BASE_URL?: string;
}
