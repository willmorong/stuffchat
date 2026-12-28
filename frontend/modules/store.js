let savedAuth = {};
try { savedAuth = JSON.parse(localStorage.getItem('stuffchat.auth') || '{}'); } catch { }

export const store = {
    baseUrl: localStorage.getItem('stuffchat.base_url') || '',
    accessToken: savedAuth.access_token || localStorage.getItem('stuffchat.access_token') || '',
    refreshTokenId: savedAuth.refresh_token_id || localStorage.getItem('stuffchat.refresh_token_id') || '',
    refreshToken: savedAuth.refresh_token || localStorage.getItem('stuffchat.refresh_token') || '',
    user: null,
    ws: null,
    channels: [],
    allUsers: [], // for channel creation modal
    currentChannelId: null,
    messages: new Map(), // channelId -> array of messages (ascending by created_at)
    unread: new Map(), // channelId -> { last_read_message_id, last_read_at, last_notified_message_id }
    oldestMessageId: new Map(), // channelId -> oldest id loaded (for pagination)
    users: new Map(), // userId -> { id, username, avatar_file_id, ... }
    members: new Map(), // channelId -> array of user_ids
    presenceCache: new Map(), // userId -> status
    typingTimers: new Map(), // userId -> timeout
    sessionId: null,
    typingUsers: new Set(), // currently typing in current channel
    theme: localStorage.getItem('stuffchat.theme') || 'dark',
    // Audio Preferences
    noiseSuppression: localStorage.getItem('stuffchat.noise_suppression') !== 'false',
    echoCancellation: localStorage.getItem('stuffchat.echo_cancellation') === 'true',
    autoGainControl: localStorage.getItem('stuffchat.auto_gain_control') === 'true',
    // Video Codec Preferences
    preferVP9: localStorage.getItem('stuffchat.prefer_vp9') === 'true',
    preferAV1: localStorage.getItem('stuffchat.prefer_av1') === 'true',
    // WebRTC
    localStream: null,
    localCameraStream: null,
    cameraEnabled: false,
    iceServers: null,
    pcs: new Map(), // pcId (userId:sessionId) -> RTCPeerConnection
    voiceUsers: new Map(), // channelId -> Set of `${userId}:${sessionId}`
    volumeMonitors: new Map(), // userId -> VolumeMonitor instance
    gainNodes: new Map(), // pcId -> GainNode
    audioSources: new Map(), // pcId -> MediaStreamAudioSourceNode
    callChannelId: null,
    inCall: false,
    userVolumes: JSON.parse(localStorage.getItem('stuffchat.user_volumes') || '{}'), // userId -> volume (0.0 - 2.0)
    // Video streaming
    localVideoStream: null,
    screenSharing: false,
    remoteVideoStreams: new Map(), // streamKey -> { pcId, userId, stream, kind }
    screenShareGainNodes: new Map(), // pcId -> GainNode (screen share audio)
    screenShareAudioSources: new Map(), // pcId -> MediaStreamAudioSourceNode (screen share audio)
    screenShareVolumes: JSON.parse(localStorage.getItem('stuffchat.screenshare_volumes') || '{}'), // userId -> volume for screenshare
    isMuted: false,
    isDeafened: false,
    // Pending attachment from paste/drop
    pendingAttachment: null,
    // Message being replied to
    pendingReplyTo: null,
    // Custom Emojis: name -> { name, created_at, created_by }
    customEmojis: new Map(),
    // Registered bot slash commands per channel: channelId -> [{ name, description, usage, bot_user_id, bot_username }]
    channelCommands: new Map(),
    // Clock sync: offset = serverTime - clientTime (positive means server is ahead)
    timeOffset: 0,
    // Search modal state
    search: {
        query: '',
        results: [],
        nextCursor: null,
        loading: false,
        error: '',
        requestSeq: 0,
    },
    pendingFocusMessageId: null,
};

export function setPendingAttachment(file) {
    store.pendingAttachment = file;
}
