import { describe, expect, it } from 'vitest';
import { describeSources, mayContainVoice } from '../audio';

describe('mayContainVoice (SEC-201)', () => {
  it('voice and microphone tracks always may', () => {
    expect(mayContainVoice({ role: 'voice' })).toBe(true);
    expect(mayContainVoice({ role: 'microphone' })).toBe(true);
    expect(mayContainVoice({ role: 'voice', sources: ['voice'] })).toBe(true);
    expect(mayContainVoice({ role: 'microphone', sources: [] })).toBe(true);
  });
  it('a mix with unknown sources (absent or null) may', () => {
    expect(mayContainVoice({ role: 'mix' })).toBe(true);
    expect(mayContainVoice({ role: 'mix', sources: null })).toBe(true);
  });
  it('a mix may when sources include voice or microphone, not otherwise', () => {
    expect(mayContainVoice({ role: 'mix', sources: ['game', 'voice'] })).toBe(true);
    expect(mayContainVoice({ role: 'mix', sources: ['microphone'] })).toBe(true);
    expect(mayContainVoice({ role: 'mix', sources: ['game'] })).toBe(false);
    expect(mayContainVoice({ role: 'mix', sources: [] })).toBe(false);
  });
  it('a game track does not', () => {
    expect(mayContainVoice({ role: 'game' })).toBe(false);
    expect(mayContainVoice({ role: 'game', sources: null })).toBe(false);
  });
});

describe('describeSources', () => {
  it('lists labels, says none for empty, null when absent', () => {
    expect(describeSources({ sources: ['game', 'microphone'] })).toBe('Game, Microphone');
    expect(describeSources({ sources: [] })).toBe('none');
    expect(describeSources({})).toBeNull();
    expect(describeSources({ sources: null })).toBeNull();
  });
});

describe('mayContainVoice: SEC-301/306/313', () => {
  it('flags a game track recorded from the whole PC', () => {
    expect(mayContainVoice({ role: 'game', sources: ['game', 'voice'] })).toBe(true);
  });
  it('keeps voice and microphone private whatever sources say', () => {
    expect(mayContainVoice({ role: 'voice', sources: ['game'] })).toBe(true);
    expect(mayContainVoice({ role: 'microphone', sources: [] })).toBe(true);
  });
  it('does not flag a plain game track', () => {
    expect(mayContainVoice({ role: 'game', sources: ['game'] })).toBe(false);
    expect(mayContainVoice({ role: 'game' })).toBe(false);
  });
});
