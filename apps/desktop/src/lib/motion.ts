/**
 * Motion gate. CSL Capture runs next to the game, so a window the player cannot see must not
 * animate: while the native window is hidden to the tray or minimised, or the document is hidden,
 * `<html data-motion="paused">` is set and base.css pauses every CSS animation and disables
 * transitions. Paused animations produce no frames, so a hidden window costs no compositor work.
 *
 * WebView2 does not reliably report hidden/minimised Tauri windows through
 * `document.visibilityState` (wry only toggles `IsVisible` for webview-level visibility), so the
 * native window state is watched too. Everything here is event driven; nothing polls.
 * `prefers-reduced-motion` is handled separately in CSS (tokens and base.css).
 */
import type { Unlisten, WindowControls } from './api';

let windowShown = true;
let documentShown = true;

function apply(): void {
  const root = document.documentElement;
  if (windowShown && documentShown) delete root.dataset.motion;
  else root.dataset.motion = 'paused';
}

/** Call right before the app hides or minimises its own window, so motion stops immediately. */
export function pauseMotionForHide(): void {
  windowShown = false;
  apply();
}

export function motionPaused(): boolean {
  return document.documentElement.dataset.motion === 'paused';
}

export function installMotionGate(controls: WindowControls): Unlisten {
  const onVisibility = () => {
    documentShown = document.visibilityState !== 'hidden';
    apply();
  };
  document.addEventListener('visibilitychange', onVisibility);
  onVisibility();

  let stopWatch: Unlisten | null = null;
  let disposed = false;
  controls
    .watchShown((shown) => {
      windowShown = shown;
      apply();
    })
    .then(
      (stop) => {
        if (disposed) stop();
        else stopWatch = stop;
      },
      () => undefined,
    );

  return () => {
    disposed = true;
    document.removeEventListener('visibilitychange', onVisibility);
    stopWatch?.();
    windowShown = true;
    documentShown = true;
    apply();
  };
}
