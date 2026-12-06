import { Keyboard } from 'lucide-react';
import { useState, type KeyboardEvent } from 'react';
import { cx } from './ui';

const MODIFIER_KEYS = new Set(['Control', 'Alt', 'Shift', 'Meta', 'AltGraph', 'OS']);

/** Map a KeyboardEvent to the accelerator syntax used by the global-shortcut plugin. */
export function acceleratorFromEvent(
  e: Pick<KeyboardEvent, 'ctrlKey' | 'altKey' | 'shiftKey' | 'metaKey' | 'key' | 'code'>,
): string | null {
  if (MODIFIER_KEYS.has(e.key)) return null;
  let key: string | null;
  const code = e.code;
  if (/^Key[A-Z]$/.test(code)) key = code.slice(3);
  else if (/^Digit[0-9]$/.test(code)) key = code.slice(5);
  else if (/^F([1-9]|1[0-9]|2[0-4])$/.test(code)) key = code;
  else if (/^Numpad[0-9]$/.test(code)) key = code;
  else {
    const named: Record<string, string> = {
      Space: 'Space',
      Tab: 'Tab',
      Insert: 'Insert',
      Delete: 'Delete',
      Home: 'Home',
      End: 'End',
      PageUp: 'PageUp',
      PageDown: 'PageDown',
      ArrowUp: 'Up',
      ArrowDown: 'Down',
      ArrowLeft: 'Left',
      ArrowRight: 'Right',
      Backquote: 'Backquote',
      Minus: 'Minus',
      Equal: 'Equal',
      BracketLeft: 'BracketLeft',
      BracketRight: 'BracketRight',
      Backslash: 'Backslash',
      Semicolon: 'Semicolon',
      Quote: 'Quote',
      Comma: 'Comma',
      Period: 'Period',
      Slash: 'Slash',
      PrintScreen: 'PrintScreen',
      ScrollLock: 'ScrollLock',
      Pause: 'Pause',
    };
    key = named[code] ?? null;
  }
  if (!key) return null;
  const mods = [
    e.ctrlKey && 'Ctrl',
    e.altKey && 'Alt',
    e.shiftKey && 'Shift',
    e.metaKey && 'Super',
  ].filter((m): m is string => Boolean(m));
  // Bare letters/digits would fire while typing in-game chat: require a modifier for those.
  if (mods.length === 0 && /^[A-Z0-9]$/.test(key)) return null;
  return [...mods, key].join('+');
}

export interface HotkeyInputProps {
  value: string;
  onChange: (accel: string) => void;
  id?: string;
  describedBy?: string | undefined;
  invalid?: boolean;
}

/** Click, then press the combination. Escape cancels. */
export function HotkeyInput({ value, onChange, id, describedBy, invalid }: HotkeyInputProps) {
  const [recording, setRecording] = useState(false);
  return (
    <button
      id={id}
      type="button"
      className={cx('hotkey', recording && 'is-recording', invalid && 'is-invalid')}
      aria-describedby={describedBy}
      aria-invalid={invalid || undefined}
      aria-label={
        recording
          ? 'Press the new shortcut, or Escape to cancel'
          : `Shortcut ${value}. Activate to change`
      }
      onClick={() => setRecording(true)}
      onBlur={() => setRecording(false)}
      onKeyDown={(e) => {
        if (!recording) return;
        e.preventDefault();
        e.stopPropagation();
        if (e.key === 'Escape') {
          setRecording(false);
          return;
        }
        const accel = acceleratorFromEvent(e);
        if (accel) {
          onChange(accel);
          setRecording(false);
        }
      }}
    >
      <Keyboard size={15} aria-hidden />
      {recording ? (
        <span className="hotkey__prompt">Press keys…</span>
      ) : (
        <span className="hotkey__keys">
          {value.split('+').map((k, i) => (
            <kbd key={`${k}-${i}`} className="kbd kbd--lg">
              {k}
            </kbd>
          ))}
        </span>
      )}
    </button>
  );
}
