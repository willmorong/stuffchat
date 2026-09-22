import { store } from './store.js';
import { $ } from './utils.js';

let _logout = () => console.warn('logout not bound');
let _connectWs = () => console.warn('connectWs not bound');
let refreshPromise = null;

export function setupApi(logoutFn, connectWsFn) {
    if (logoutFn) _logout = logoutFn;
    if (connectWsFn) _connectWs = connectWsFn;
}

export function saveTokens({ access_token, refresh_token_id, refresh_token }) {
    store.accessToken = access_token;
    store.refreshTokenId = refresh_token_id;
    store.refreshToken = refresh_token;
    localStorage.setItem('stuffchat.access_token', access_token);
    localStorage.setItem('stuffchat.refresh_token_id', refresh_token_id);
    localStorage.setItem('stuffchat.refresh_token', refresh_token);
    localStorage.setItem('stuffchat.auth', JSON.stringify({ access_token, refresh_token_id, refresh_token }));
}

export function clearTokens() {
    store.accessToken = '';
    store.refreshTokenId = '';
    store.refreshToken = '';
    localStorage.removeItem('stuffchat.access_token');
    localStorage.removeItem('stuffchat.refresh_token_id');
    localStorage.removeItem('stuffchat.refresh_token');
    localStorage.removeItem('stuffchat.auth');
}

window.addEventListener('storage', (event) => {
    if (event.key !== 'stuffchat.auth') return;
    if (!event.newValue) {
        store.accessToken = '';
        store.refreshTokenId = '';
        store.refreshToken = '';
        return;
    }
    try {
        const data = JSON.parse(event.newValue);
        store.accessToken = data.access_token || '';
        store.refreshTokenId = data.refresh_token_id || '';
        store.refreshToken = data.refresh_token || '';
    } catch { }
});

export async function refreshTokens(options = {}) {
    const { reconnectWs = true } = options;
    if (refreshPromise) return refreshPromise;
    const refreshTokenId = store.refreshTokenId;
    const refreshToken = store.refreshToken;
    const performRefresh = async () => {
        try {
            try {
                const latest = JSON.parse(localStorage.getItem('stuffchat.auth') || '{}');
                if (latest.refresh_token_id && latest.refresh_token_id !== refreshTokenId) {
                    store.accessToken = latest.access_token;
                    store.refreshTokenId = latest.refresh_token_id;
                    store.refreshToken = latest.refresh_token;
                    return true;
                }
            } catch { }
            const response = await fetch(store.baseUrl + '/api/auth/refresh', {
                method: 'POST',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify({ refresh_token_id: refreshTokenId, refresh_token: refreshToken })
            });
            if (!response.ok) {
                if ((response.status === 401 || response.status === 403) && store.refreshTokenId === refreshTokenId) {
                    _logout(true, false);
                }
                return false;
            }
            const data = await response.json();
            if (store.refreshTokenId !== refreshTokenId) return true;
            saveTokens(data);
            if (reconnectWs) {
                _connectWs(true);
            }
            return true;
        } catch (e) {
            console.warn('Refresh failed', e);
            return false;
        }
    };
    const operation = navigator.locks
        ? navigator.locks.request(`stuffchat-auth-refresh:${store.baseUrl}`, performRefresh)
        : performRefresh();
    refreshPromise = operation.finally(() => { refreshPromise = null; });
    return refreshPromise;
}

export async function apiFetch(path, opts = {}, retry = true) {
    if (!store.baseUrl) throw new Error('Base URL not set');
    const headers = new Headers(opts.headers || {});
    headers.set('Content-Type', headers.get('Content-Type') || 'application/json');
    if (store.accessToken) headers.set('Authorization', 'Bearer ' + store.accessToken);
    const res = await fetch(store.baseUrl + path, { ...opts, headers });
    if (res.status === 204) return null;
    if (res.ok) {
        const ct = res.headers.get('Content-Type') || '';
        return ct.includes('application/json') ? res.json() : res.text();
    }
    if (res.status === 401 && retry && store.refreshTokenId && store.refreshToken) {
        const ok = await refreshTokens();
        if (ok) return apiFetch(path, opts, false);
    }
    let errMsg = 'Request failed';
    try { const data = await res.json(); if (data && data.error) errMsg = data.error; } catch { }
    throw new Error(errMsg + ' (' + res.status + ')');
}

export async function apiBlobFetch(path, opts = {}, retry = true) {
    if (!store.baseUrl) throw new Error('Base URL not set');
    const headers = new Headers(opts.headers || {});
    if (store.accessToken) headers.set('Authorization', 'Bearer ' + store.accessToken);
    const res = await fetch(store.baseUrl + path, { ...opts, headers });
    if (res.ok) return res.blob();
    if (res.status === 401 && retry && store.refreshTokenId && store.refreshToken) {
        const ok = await refreshTokens();
        if (ok) return apiBlobFetch(path, opts, false);
    }
    throw new Error('Request failed (' + res.status + ')');
}

export async function apiFormFetch(path, opts = {}, retry = true) {
    if (!store.baseUrl) throw new Error('Base URL not set');
    const headers = new Headers(opts.headers || {});
    if (store.accessToken) headers.set('Authorization', 'Bearer ' + store.accessToken);
    const res = await fetch(store.baseUrl + path, { ...opts, headers });
    if (res.ok) {
        const ct = res.headers.get('Content-Type') || '';
        return ct.includes('application/json') ? res.json() : res.text();
    }
    if (res.status === 401 && retry && store.refreshTokenId && store.refreshToken) {
        if (await refreshTokens()) return apiFormFetch(path, opts, false);
    }
    let message = 'Request failed';
    try { const data = await res.json(); if (data?.error) message = data.error; } catch { }
    throw new Error(`${message} (${res.status})`);
}

export async function apiUploadWithProgress(path, formData, onProgress, retry = true) {
    const response = await new Promise((resolve, reject) => {
        const xhr = new XMLHttpRequest();
        xhr.open('POST', store.baseUrl + path);
        if (store.accessToken) xhr.setRequestHeader('Authorization', 'Bearer ' + store.accessToken);
        xhr.upload.onprogress = onProgress;
        xhr.onload = () => resolve(xhr);
        xhr.onerror = () => reject(new Error('Network error during upload'));
        xhr.send(formData);
    });
    if (response.status >= 200 && response.status < 300) {
        try { return JSON.parse(response.responseText); } catch { throw new Error('Invalid response'); }
    }
    if (response.status === 401 && retry && store.refreshTokenId && store.refreshToken) {
        if (await refreshTokens()) return apiUploadWithProgress(path, formData, onProgress, false);
    }
    let message = 'File upload failed';
    try { const data = JSON.parse(response.responseText); if (data.error) message = data.error; } catch { }
    throw new Error(message);
}

export async function checkServer(url) {
    try {
        const res = await fetch(url + '/api/health');
        if (!res.ok) throw new Error('Server not responding');
        const data = await res.json();
        if (data.config && data.config.invite_only) {
            const regInviteRow = $('#regInviteRow');
            if (regInviteRow) regInviteRow.style.display = 'flex';
        } else {
            const regInviteRow = $('#regInviteRow');
            if (regInviteRow) regInviteRow.style.display = 'none';
        }
        return data.version ? true : false;
    } catch (e) {
        console.error('Server check failed:', e);
        throw new Error('Could not connect to server');
    }
}
