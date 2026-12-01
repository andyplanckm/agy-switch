import { useSyncExternalStore } from 'react';

const STORAGE_KEY = 'accounts_privacy_mode';
const EVENT_NAME = 'agy-privacy-mode-change';

export function getPrivacyMode(): boolean {
  try {
    return localStorage.getItem(STORAGE_KEY) === 'true';
  } catch {
    return false;
  }
}

export function setPrivacyMode(enabled: boolean): void {
  try {
    localStorage.setItem(STORAGE_KEY, String(enabled));
  } catch {
    // ignore storage errors
  }
  if (typeof window !== 'undefined') {
    window.dispatchEvent(new CustomEvent(EVENT_NAME));
  }
}

export function togglePrivacyMode(): void {
  setPrivacyMode(!getPrivacyMode());
}

function subscribe(callback: () => void): () => void {
  if (typeof window === 'undefined') return () => {};
  const onStorage = (event: StorageEvent) => {
    if (event.key === STORAGE_KEY) callback();
  };
  window.addEventListener(EVENT_NAME, callback);
  window.addEventListener('storage', onStorage);
  return () => {
    window.removeEventListener(EVENT_NAME, callback);
    window.removeEventListener('storage', onStorage);
  };
}

export function usePrivacyMode(): [boolean, () => void] {
  const hidden = useSyncExternalStore(subscribe, getPrivacyMode, () => false);
  return [hidden, togglePrivacyMode];
}

/**
 * Mask an email address while keeping prefix/suffix recognizable across multiple accounts.
 * - len >= 5: first 2 + "****" + last 2 + "@domain" (e.g. hu****in@gmail.com)
 * - len 3..4: first 1 + "***" + last 1 + "@domain"
 * - len 1..2: first 1 + "***@domain"
 */
export function maskEmail(email: string | null | undefined, hidden = true): string {
  if (!email) return '';
  if (!hidden) return email;
  const trimmed = email.trim();
  const atIndex = trimmed.indexOf('@');
  if (atIndex <= 0) {
    const chars = Array.from(trimmed);
    if (chars.length <= 2) return `${chars[0] || ''}***`;
    return `${chars[0]}***${chars[chars.length - 1]}`;
  }
  const local = Array.from(trimmed.slice(0, atIndex));
  const domain = trimmed.slice(atIndex);
  if (local.length >= 5) {
    return `${local.slice(0, 2).join('')}****${local.slice(-2).join('')}${domain}`;
  }
  if (local.length >= 3) {
    return `${local[0]}***${local[local.length - 1]}${domain}`;
  }
  return `${local[0] || '*'}***${domain}`;
}

export function maskDisplayName(name: string | null | undefined, hidden = true): string {
  if (!name) return '';
  if (!hidden) return name;
  const trimmed = name.trim();
  if (!trimmed) return '';
  if (trimmed.includes('@')) return maskEmail(trimmed, true);
  const chars = Array.from(trimmed);
  if (chars.length <= 1) return `${chars[0]}***`;
  return `${chars[0]}***`;
}

export function formatAccountLabel(
  account: { email: string; name?: string | null; custom_label?: string | null },
  hidden: boolean,
): string {
  if (account.custom_label) return account.custom_label;
  if (account.name) return hidden ? maskDisplayName(account.name, true) : account.name;
  return maskEmail(account.email, hidden);
}
