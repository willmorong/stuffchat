import { store } from './store.js';
import { apiFetch, apiFormFetch } from './api.js';
import { $, buildAvatarUrl } from './utils.js';

let adminUsers = [];
let adminRoles = [];
let adminLogs = [];
let adminLoaded = false;
const ADMIN_PERMISSION = 1;
const MIN_PASSWORD_LENGTH = 8;

function hasAdminPermission() {
    const perms = store.user?.permissions;
    if (typeof perms !== 'number') return false;
    return (perms & ADMIN_PERMISSION) === ADMIN_PERMISSION;
}

export function hasAdminRole() {
    return hasAdminPermission();
}

export function refreshAdminVisibility() {
    const btn = $('#btnOpenAdmin');
    if (!btn) return;
    btn.style.display = hasAdminRole() ? 'inline-flex' : 'none';
}

function setStatus(msg, isError = false) {
    const el = $('#adminStatus');
    if (!el) return;
    el.textContent = msg || '';
    el.classList.toggle('error', isError);
}

function setPasswordStatus(msg, isError = false) {
    const el = $('#adminPasswordStatus');
    if (!el) return;
    el.textContent = msg || '';
    el.classList.toggle('error', isError);
    el.classList.toggle('hint', !isError);
}

function closeAdminModal() {
    $('#adminModal').classList.add('hidden');
}

async function openAdminModal() {
    if (!hasAdminRole()) return;
    $('#adminModal').classList.remove('hidden');
    await loadAdminData();
}

async function loadAdminData() {
    try {
        const [users, roles, logs] = await Promise.all([
            apiFetch('/api/admin/users'),
            apiFetch('/api/admin/roles'),
            apiFetch('/api/admin/logs?limit=100')
        ]);
        adminUsers = users;
        adminRoles = roles;
        adminLogs = logs;
        renderAdminUsers();
        renderAdminRoles();
        renderAdminLogs();
        adminLoaded = true;
        setStatus('');
    } catch (e) {
        setStatus(e.message, true);
    }
}

function renderAdminUsers() {
    const select = $('#adminUserSelect');
    if (!select) return;
    const current = select.value;
    select.innerHTML = '';
    const placeholder = document.createElement('option');
    placeholder.value = '';
    placeholder.textContent = 'Select a user…';
    select.appendChild(placeholder);

    adminUsers.forEach(u => {
        const opt = document.createElement('option');
        opt.value = u.id;
        opt.textContent = u.username || u.id.slice(0, 8);
        select.appendChild(opt);
    });

    if (current) select.value = current;
    if (!select.value && adminUsers.length) {
        select.value = adminUsers[0].id;
    }
    renderSelectedUser();
}

function renderSelectedUser() {
    const select = $('#adminUserSelect');
    if (!select) return;
    const user = adminUsers.find(u => u.id === select.value);

    const avatar = $('#adminUserAvatarPreview');
    if (avatar) {
        if (user?.avatar_file_id) {
            avatar.innerHTML = `<img src="${buildAvatarUrl(user.avatar_file_id)}" alt="avatar">`;
        } else {
            avatar.innerHTML = '';
        }
    }

    $('#adminUsername').value = user?.username || '';
    $('#adminEmail').value = user?.email || '';
    $('#adminIsBot').checked = !!user?.is_bot;
    $('#adminNewPassword').value = '';
    $('#adminAvatarFile').value = '';
    setPasswordStatus('');

    renderUserRoles(user);
}

function renderUserRoles(user) {
    const select = $('#adminUserRoles');
    if (!select) return;
    select.innerHTML = '';
    adminRoles.forEach(r => {
        const opt = document.createElement('option');
        opt.value = r.id;
        opt.textContent = r.name;
        select.appendChild(opt);
    });
    const roleIds = new Set((user?.roles || []).map(r => r.id));
    Array.from(select.options).forEach(o => {
        o.selected = roleIds.has(o.value);
    });
}

function renderAdminRoles() {
    const body = $('#adminRoleList');
    if (!body) return;
    body.innerHTML = '';
    adminRoles.forEach(r => {
        const tr = document.createElement('tr');
        const idCell = document.createElement('td');
        idCell.style.cssText = 'padding: 8px; font-family: monospace;';
        idCell.textContent = r.id;
        const nameCell = document.createElement('td');
        nameCell.style.padding = '8px';
        nameCell.textContent = r.name;
        const actionCell = document.createElement('td');
        actionCell.style.cssText = 'padding: 8px; text-align:right;';
        const button = document.createElement('button');
        button.className = 'iconbtn danger';
        button.dataset.roleId = r.id;
        button.title = 'Delete role';
        const icon = document.createElement('i');
        icon.className = 'bi bi-trash';
        button.appendChild(icon);
        actionCell.appendChild(button);
        tr.append(idCell, nameCell, actionCell);
        body.appendChild(tr);
    });

    body.querySelectorAll('button[data-role-id]').forEach(btn => {
        btn.addEventListener('click', async () => {
            const roleId = btn.getAttribute('data-role-id');
            if (!roleId) return;
            try {
                await apiFetch(`/api/admin/roles/${encodeURIComponent(roleId)}`, { method: 'DELETE' });
                await loadAdminData();
            } catch (e) {
                setStatus(e.message, true);
            }
        });
    });
}

function formatAdminLogInfo(entry) {
    const info = entry?.action_info || {};
    const changes = info.changes ? JSON.stringify(info.changes) : null;

    switch (entry.action_type) {
        case 'user.updated':
            return `target=${info.target_user_id || 'unknown'} changes=${changes || '{}'}`;
        case 'user.bot_created':
            return `target=${info.target_user_id || 'unknown'} username=${info.username || 'unknown'}`;
        case 'user.password_set':
            return `target=${info.target_user_id || 'unknown'}`;
        case 'user.avatar_updated':
            return `target=${info.target_user_id || 'unknown'} avatar=${info.avatar_file_id || 'none'}`;
        case 'user.roles_updated':
            return `target=${info.target_user_id || 'unknown'} roles=${JSON.stringify(info.new_roles || [])}`;
        case 'role.created':
            return `role=${info.role_name || info.role_id || 'unknown'} permissions=${info.permissions ?? 0}`;
        case 'role.deleted':
            return `role=${info.role_name || info.role_id || 'unknown'}`;
        case 'channel.created':
            return `channel=${info.channel_name || info.channel_id || 'unknown'} private=${!!info.is_private} voice=${!!info.is_voice}`;
        case 'channel.updated':
            return `channel=${info.channel_id || 'unknown'} changes=${changes || '{}'}`;
        case 'channel.deleted':
            return `channel=${info.channel_name || info.channel_id || 'unknown'}`;
        case 'channel.members_modified':
            return `channel=${info.channel_id || 'unknown'} add=${JSON.stringify(info.added_user_ids || [])} remove=${JSON.stringify(info.removed_user_ids || [])}`;
        case 'message.flagged': {
            const sender = info.message_sender || {};
            const senderLabel = sender.username || sender.id || 'unknown';
            const flaggerLabel = entry.actor?.username || entry.actor?.id || 'unknown';
            const content = info.message_content ? String(info.message_content) : '[no text content]';
            return `message=${info.message_id || 'unknown'} sender=${senderLabel} flagged_by=${flaggerLabel} content=${content}`;
        }
        default:
            return JSON.stringify(info);
    }
}

function renderAdminLogs() {
    const body = $('#adminLogList');
    if (!body) return;
    body.innerHTML = '';

    if (!adminLogs.length) {
        const tr = document.createElement('tr');
        const td = document.createElement('td');
        td.colSpan = 4;
        td.className = 'hint';
        td.textContent = 'No admin log entries yet.';
        tr.appendChild(td);
        body.appendChild(tr);
        return;
    }

    adminLogs.forEach(entry => {
        const tr = document.createElement('tr');

        const ts = document.createElement('td');
        ts.textContent = entry.created_at ? new Date(entry.created_at).toLocaleString() : 'Unknown';

        const actor = document.createElement('td');
        actor.textContent = entry.actor?.username || entry.actor?.id || 'Unknown';

        const action = document.createElement('td');
        action.textContent = entry.action_type || 'unknown';

        const info = document.createElement('td');
        const infoInner = document.createElement('div');
        infoInner.className = 'admin-log-info';
        infoInner.textContent = formatAdminLogInfo(entry);
        info.appendChild(infoInner);

        tr.appendChild(ts);
        tr.appendChild(actor);
        tr.appendChild(action);
        tr.appendChild(info);
        body.appendChild(tr);
    });
}

async function saveUserInfo() {
    const userId = $('#adminUserSelect').value;
    if (!userId) return;
    const username = $('#adminUsername').value.trim();
    const email = $('#adminEmail').value.trim();
    const is_bot = !!$('#adminIsBot')?.checked;
    try {
        await apiFetch(`/api/admin/users/${encodeURIComponent(userId)}`, {
            method: 'PATCH',
            body: JSON.stringify({
                username: username || null,
                email: email || null,
                is_bot,
            })
        });
        await loadAdminData();
        setStatus('User info saved.');
    } catch (e) {
        setStatus(e.message, true);
    }
}

async function toggleUserBot() {
    const userId = $('#adminUserSelect').value;
    const checkbox = $('#adminIsBot');
    if (!userId || !checkbox) return;
    const is_bot = !!checkbox.checked;
    try {
        await apiFetch(`/api/admin/users/${encodeURIComponent(userId)}`, {
            method: 'PATCH',
            body: JSON.stringify({ is_bot })
        });
        await loadAdminData();
        setStatus(is_bot ? 'Marked user as bot.' : 'Removed bot status.');
    } catch (e) {
        checkbox.checked = !is_bot;
        setStatus(e.message, true);
    }
}

async function setUserPassword() {
    const userId = $('#adminUserSelect').value;
    if (!userId) return;
    const new_password = $('#adminNewPassword').value;
    if (new_password.length < MIN_PASSWORD_LENGTH) {
        setPasswordStatus(`Password must be at least ${MIN_PASSWORD_LENGTH} characters.`, true);
        return;
    }
    setPasswordStatus('');
    try {
        await apiFetch(`/api/admin/users/${encodeURIComponent(userId)}/password`, {
            method: 'PUT',
            body: JSON.stringify({ new_password })
        });
        $('#adminNewPassword').value = '';
        setPasswordStatus('Password updated.');
    } catch (e) {
        setPasswordStatus(e.message, true);
    }
}

async function uploadUserAvatar() {
    const userId = $('#adminUserSelect').value;
    const file = $('#adminAvatarFile').files?.[0];
    if (!userId || !file) return;
    const fd = new FormData();
    fd.append('file', file);
    try {
        await apiFormFetch(`/api/admin/users/${encodeURIComponent(userId)}/avatar`, {
            method: 'PUT',
            body: fd
        });
    } catch (e) {
        setStatus(e.message, true);
        return;
    }
    await loadAdminData();
}

async function updateUserRoles() {
    const userId = $('#adminUserSelect').value;
    if (!userId) return;
    const roleIds = Array.from($('#adminUserRoles').selectedOptions).map(o => o.value);
    try {
        await apiFetch(`/api/admin/users/${encodeURIComponent(userId)}/roles`, {
            method: 'PUT',
            body: JSON.stringify({ role_ids: roleIds })
        });
        await loadAdminData();
    } catch (e) {
        setStatus(e.message, true);
    }
}

async function createRole() {
    const name = $('#adminRoleName').value.trim();
    if (!name) return;
    try {
        await apiFetch('/api/admin/roles', {
            method: 'POST',
            body: JSON.stringify({ name })
        });
        $('#adminRoleName').value = '';
        await loadAdminData();
    } catch (e) {
        setStatus(e.message, true);
    }
}

export function bindAdminEvents() {
    const btn = $('#btnOpenAdmin');
    const modal = $('#adminModal');
    if (!btn || !modal) return;

    btn.addEventListener('click', openAdminModal);
    $('#btnCloseAdmin').addEventListener('click', closeAdminModal);
    modal.addEventListener('click', (e) => {
        if (e.target === modal || e.target === $('#adminModal .modal-backdrop')) closeAdminModal();
    });

    $('#btnAdminRefresh').addEventListener('click', loadAdminData);
    $('#btnAdminRefreshLogs').addEventListener('click', loadAdminData);
    $('#adminUserSelect').addEventListener('change', renderSelectedUser);
    $('#adminNewPassword').addEventListener('input', () => setPasswordStatus(''));
    $('#adminIsBot')?.addEventListener('change', toggleUserBot);

    $('#btnAdminSaveUser').addEventListener('click', saveUserInfo);
    $('#btnAdminSetPassword').addEventListener('click', setUserPassword);
    $('#btnAdminUploadAvatar').addEventListener('click', uploadUserAvatar);
    $('#btnAdminSaveRoles').addEventListener('click', updateUserRoles);

    $('#btnAdminCreateRole').addEventListener('click', createRole);

    refreshAdminVisibility();
    if (adminLoaded) renderAdminUsers();
}
