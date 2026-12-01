import { useEffect, useState } from 'react';
import { request } from '../../utils/request';

const cache = new Map<string, Promise<string | null>>();
const updatedEvent = 'agy-account-avatar-updated';

/** Reload mounted avatars as well as invalidating future requests. */
export function invalidateAccountAvatar(id: string) {
    for (const key of cache.keys()) if (key.startsWith(`${id}:`)) cache.delete(key);
    if (typeof window !== 'undefined') window.dispatchEvent(new CustomEvent(updatedEvent, { detail: id }));
}
export default function AccountAvatar({ id, email, label, tier }: { id: string; email: string; label: string; tier: string }) {
    const [revision, setRevision] = useState(0);
    useEffect(() => {
        const reload = (event: Event) => {
            if ((event as CustomEvent<string>).detail === id) setRevision(value => value + 1);
        };
        window.addEventListener(updatedEvent, reload);
        return () => window.removeEventListener(updatedEvent, reload);
    }, [id]);
    const [photo, setPhoto] = useState<string | null>(null);
    useEffect(() => {
        let active = true;
        setPhoto(null);
        const key = `${id}:${email}`;
        if (!cache.has(key)) cache.set(key, request<string | null>('get_account_avatar', { accountId: id })
            .then(value => value?.startsWith('data:image/png;base64,') ? value : null).catch(() => null));
        void cache.get(key)!.then(value => { if (active) setPhoto(value); });
        return () => { active = false; };
    }, [id, email, revision]);
    return photo ? <img className="account-avatar account-profile-photo" src={photo} alt={label} onError={() => setPhoto(null)} />
        : <span className={`account-avatar avatar-${tier}`} aria-hidden="true">{label.slice(0, 1).toUpperCase()}</span>;
}
