import { store } from './store.js';
import { apiFetch } from './api.js';
import { $, playNotificationSound, buildAvatarUrl, el } from './utils.js';
import { sharePlay } from './shareplay.js';
import { activities } from './activities/index.js';

const DEFAULT_ICE_SERVERS = [
    {
        urls: [
            'stun:stun.l.google.com:19302',
            'stun:stun1.l.google.com:19302',
            'stun:stun.cloudflare.com:3478'
        ]
    }
];

const CONNECT_TIMEOUT_MS = 8000;
const DISCONNECTED_GRACE_MS = 2500;
const RECOVERY_BACKOFF_MS = [5000, 8000, 12000];
const SPEAKING_POLL_INTERVAL_MS = 60;

let sharedAudioCtx = null;
const peerSessions = new Map(); // pcId -> PeerSession

/**
 * Converts a linear slider value (0-2) to a perceptual gain value using an x^3 curve.
 */
function sliderToGain(sliderVal) {
    if (sliderVal <= 0) return 0;
    return sliderVal * sliderVal * sliderVal;
}

/**
 * Returns the shared AudioContext, creating/resuming it as needed.
 */
async function getAudioCtx() {
    if (!sharedAudioCtx || sharedAudioCtx.state === 'closed') {
        sharedAudioCtx = new (window.AudioContext || window.webkitAudioContext)();
    }
    if (sharedAudioCtx.state === 'suspended') {
        try {
            await sharedAudioCtx.resume();
        } catch (e) {
            console.warn('AudioContext resume failed, creating new context:', e);
            sharedAudioCtx = new (window.AudioContext || window.webkitAudioContext)();
        }
    }
    return sharedAudioCtx;
}

/**
 * Shared speaking-level monitor that drives avatar outline indicators on a single throttled timer.
 */
class SpeakingMonitor {
    constructor() {
        this.entries = new Map(); // uid -> { stream, element, source, analyser, dataArray, lastBorder }
        this.intervalId = null;
    }

    async attach(uid, stream, element) {
        const existing = this.entries.get(uid);
        if (existing && existing.stream === stream) {
            existing.element = element;
            return;
        }
        this.detach(uid);

        try {
            const audioCtx = await getAudioCtx();
            const analyser = audioCtx.createAnalyser();
            analyser.fftSize = 256;
            const source = audioCtx.createMediaStreamSource(stream);
            source.connect(analyser);

            // Guard against detach/leave while awaiting getAudioCtx()
            if (!store.inCall) {
                source.disconnect();
                analyser.disconnect();
                return;
            }

            this.entries.set(uid, {
                stream,
                element,
                source,
                analyser,
                dataArray: new Uint8Array(analyser.frequencyBinCount),
                lastBorder: -1
            });
            this.ensureRunning();
        } catch (e) {
            console.warn(`Failed to attach speaking monitor for ${uid}:`, e);
        }
    }

    detach(uid) {
        const entry = this.entries.get(uid);
        if (!entry) return;
        try { entry.source.disconnect(); } catch { }
        try { entry.analyser.disconnect(); } catch { }
        if (entry.element) {
            entry.element.style.outline = 'none';
        }
        this.entries.delete(uid);
        if (this.entries.size === 0 && this.intervalId) {
            clearInterval(this.intervalId);
            this.intervalId = null;
        }
    }

    clear() {
        for (const uid of Array.from(this.entries.keys())) {
            this.detach(uid);
        }
    }

    ensureRunning() {
        if (this.intervalId) return;
        this.intervalId = setInterval(() => {
            if (document.hidden) return;
            for (const entry of this.entries.values()) {
                if (!entry.element || !entry.element.isConnected) continue;
                entry.analyser.getByteFrequencyData(entry.dataArray);
                let sum = 0;
                for (let i = 0; i < entry.dataArray.length; i++) {
                    sum += entry.dataArray[i];
                }
                const avg = sum / entry.dataArray.length;
                const borderSize = Math.round(Math.min(5, (avg / 30) * 5));
                if (borderSize !== entry.lastBorder) {
                    entry.element.style.outline = borderSize > 0
                        ? `${borderSize}px solid var(--accent-2)`
                        : 'none';
                    entry.lastBorder = borderSize;
                }
            }
        }, SPEAKING_POLL_INTERVAL_MS);
    }
}

const speakingMonitor = new SpeakingMonitor();

function endpointId(userId, sessionId) {
    return `${userId || ''}:${sessionId || ''}`;
}

function localEndpointId() {
    return endpointId(store.user?.id, store.sessionId);
}

function isPeerDesired(pcId) {
    if (!store.inCall || !store.callChannelId) return false;
    const users = store.voiceUsers.get(store.callChannelId);
    return !!users && users.has(pcId);
}

async function loadIceServers() {
    if (Array.isArray(store.iceServers) && store.iceServers.length > 0) {
        return store.iceServers;
    }
    try {
        const res = await apiFetch('/api/call/config');
        if (res && Array.isArray(res.ice_servers) && res.ice_servers.length > 0) {
            store.iceServers = res.ice_servers;
            return store.iceServers;
        }
    } catch (e) {
        console.warn('Failed to fetch ICE server config, using defaults:', e);
    }
    store.iceServers = DEFAULT_ICE_SERVERS;
    return store.iceServers;
}

function sendSignal(toUserId, toSessionId, data) {
    if (store.ws && store.ws.readyState === WebSocket.OPEN && store.callChannelId) {
        store.ws.send(JSON.stringify({
            type: 'webrtc_signal',
            channel_id: store.callChannelId,
            to_user_id: toUserId,
            to_session_id: toSessionId,
            data
        }));
    }
}

/**
 * Clean, CRLF-preserving SDP helper that configures Opus fmtp parameters without touching video lines.
 */
function optimizeOpusSdp(sdp) {
    if (!sdp) return sdp;
    const eol = sdp.includes('\r\n') ? '\r\n' : '\n';
    const lines = sdp.split(eol);

    let opusPt = null;
    for (const line of lines) {
        const match = /^a=rtpmap:(\d+)\s+opus\/48000\/2/i.exec(line);
        if (match) {
            opusPt = match[1];
            break;
        }
    }
    if (!opusPt) return sdp;

    const desiredParams = {
        useinbandfec: '1',
        usedtx: '1',
        maxaveragebitrate: '128000'
    };

    const fmtpPrefix = `a=fmtp:${opusPt} `;
    let foundFmtp = false;
    for (let i = 0; i < lines.length; i++) {
        if (lines[i].startsWith(fmtpPrefix)) {
            const rawParams = lines[i].slice(fmtpPrefix.length).split(';').filter(Boolean);
            const paramMap = new Map();
            for (const kv of rawParams) {
                const idx = kv.indexOf('=');
                if (idx >= 0) {
                    paramMap.set(kv.slice(0, idx).trim(), kv.slice(idx + 1).trim());
                } else {
                    paramMap.set(kv.trim(), null);
                }
            }
            for (const [k, v] of Object.entries(desiredParams)) {
                paramMap.set(k, v);
            }
            const serialized = Array.from(paramMap.entries())
                .map(([k, v]) => (v === null ? k : `${k}=${v}`))
                .join(';');
            lines[i] = `${fmtpPrefix}${serialized}`;
            foundFmtp = true;
            break;
        }
    }

    if (!foundFmtp) {
        const rtpmapPrefix = `a=rtpmap:${opusPt} `;
        const rtpmapIdx = lines.findIndex(l => l.startsWith(rtpmapPrefix));
        if (rtpmapIdx >= 0) {
            lines.splice(
                rtpmapIdx + 1,
                0,
                `a=fmtp:${opusPt} maxaveragebitrate=128000;stereo=0;useinbandfec=1;usedtx=1`
            );
        }
    }

    return lines.join(eol);
}

/**
 * Prefers Opus on an audio transceiver using standard RTCRtpTransceiver.setCodecPreferences.
 */
function configureAudioSender(sender, pc) {
    const transceiver = pc.getTransceivers().find(t => t.sender === sender);
    if (!transceiver || typeof transceiver.setCodecPreferences !== 'function') return;
    const capabilities = RTCRtpSender.getCapabilities?.('audio');
    if (!capabilities?.codecs?.length) return;

    const opus = capabilities.codecs.filter(c => c.mimeType.toLowerCase() === 'audio/opus');
    if (opus.length === 0) return;
    const others = capabilities.codecs.filter(c => c.mimeType.toLowerCase() !== 'audio/opus');
    try {
        transceiver.setCodecPreferences([...opus, ...others]);
    } catch (e) {
        console.warn('Could not set audio codec preferences:', e);
    }
}

/**
 * Configures video codec preferences and sender bitrate/framerate parameters.
 */
async function configureVideoSender(sender, pc, kind = 'screen') {
    const transceiver = pc.getTransceivers().find(t => t.sender === sender);
    if (transceiver && typeof transceiver.setCodecPreferences === 'function') {
        const capabilities = RTCRtpSender.getCapabilities?.('video');
        if (capabilities?.codecs?.length) {
            const codecs = capabilities.codecs.slice();
            const order = [];
            if (store.preferAV1) order.push('video/av1');
            if (store.preferVP9) order.push('video/vp9');
            order.push('video/h264');

            codecs.sort((a, b) => {
                const aMime = a.mimeType.toLowerCase();
                const bMime = b.mimeType.toLowerCase();
                const aIdx = order.indexOf(aMime);
                const bIdx = order.indexOf(bMime);
                return (aIdx === -1 ? 999 : aIdx) - (bIdx === -1 ? 999 : bIdx);
            });
            try {
                transceiver.setCodecPreferences(codecs);
            } catch (e) {
                console.warn('Could not set video codec preferences:', e);
            }
        }
    }

    try {
        const params = sender.getParameters();
        if (!params.encodings || params.encodings.length === 0) {
            params.encodings = [{}];
        }
        if (kind === 'camera') {
            params.encodings[0].maxBitrate = 2500000;
            params.encodings[0].maxFramerate = 30;
        } else {
            params.encodings[0].maxBitrate = 8000000;
            params.encodings[0].maxFramerate = 60;
        }
        params.encodings[0].networkPriority = 'high';
        await sender.setParameters(params);
    } catch (e) {
        console.warn('Could not set video sender parameters:', e);
    }
}

/**
 * Manages a single remote peer connection with serialized Perfect Negotiation,
 * generation tagging, and fast escalating ICE-restart -> full-rebuild recovery.
 */
class PeerSession {
    constructor(userId, sessionId, iceServers) {
        this.userId = userId;
        this.sessionId = sessionId;
        this.pcId = endpointId(userId, sessionId);
        this.iceServers = iceServers;
        this.polite = localEndpointId() < this.pcId;
        this.generation = 1;
        this.closed = false;

        this.pc = null;
        this.makingOffer = false;
        this.ignoreOffer = false;
        this.isSettingRemoteAnswerPending = false;
        this.needsNegotiation = false;
        this.pendingCandidates = [];
        this.signalChain = Promise.resolve();

        this.connectTimer = null;
        this.recoveryTimer = null;
        this.recoveryAttempt = 0;

        this.senders = {
            mic: null,
            camera: null,
            screenVideo: null,
            screenAudio: null
        };

        this.remoteAudioEl = null;
        this.remoteAudioSource = null;
        this.remoteAudioGain = null;
        this.remoteScreenAudioSource = null;
        this.remoteScreenAudioGain = null;
        this.remoteVideoKeys = new Set();

        this.createPc();
    }

    isConnected() {
        if (!this.pc || this.closed) return false;
        return this.pc.connectionState === 'connected' ||
            this.pc.iceConnectionState === 'connected' ||
            this.pc.iceConnectionState === 'completed';
    }

    clearTimers() {
        if (this.connectTimer) {
            clearTimeout(this.connectTimer);
            this.connectTimer = null;
        }
        if (this.recoveryTimer) {
            clearTimeout(this.recoveryTimer);
            this.recoveryTimer = null;
        }
    }

    teardownPcOnly() {
        this.clearTimers();
        this.makingOffer = false;
        this.ignoreOffer = false;
        this.isSettingRemoteAnswerPending = false;
        this.needsNegotiation = false;
        this.pendingCandidates = [];
        this.senders = { mic: null, camera: null, screenVideo: null, screenAudio: null };

        if (this.pc) {
            this.pc.onicecandidate = null;
            this.pc.onnegotiationneeded = null;
            this.pc.onconnectionstatechange = null;
            this.pc.oniceconnectionstatechange = null;
            this.pc.onicecandidateerror = null;
            this.pc.ontrack = null;
            try {
                if (this.pc.connectionState !== 'closed') {
                    this.pc.close();
                }
            } catch { }
            this.pc = null;
        }
        store.pcs.delete(this.pcId);
        this.cleanupRemoteMedia();
    }

    cleanupRemoteMedia() {
        if (this.remoteAudioEl) {
            this.remoteAudioEl.srcObject = null;
            this.remoteAudioEl.remove();
            this.remoteAudioEl = null;
        }
        if (this.remoteAudioGain) {
            try { this.remoteAudioGain.disconnect(); } catch { }
            this.remoteAudioGain = null;
        }
        if (this.remoteAudioSource) {
            try { this.remoteAudioSource.disconnect(); } catch { }
            this.remoteAudioSource = null;
        }
        store.gainNodes.delete(this.pcId);
        store.audioSources.delete(this.pcId);

        this.cleanupScreenShareAudio();

        for (const key of this.remoteVideoKeys) {
            store.remoteVideoStreams.delete(key);
        }
        this.remoteVideoKeys.clear();
    }

    cleanupScreenShareAudio() {
        if (this.remoteScreenAudioGain) {
            try { this.remoteScreenAudioGain.disconnect(); } catch { }
            this.remoteScreenAudioGain = null;
        }
        if (this.remoteScreenAudioSource) {
            try { this.remoteScreenAudioSource.disconnect(); } catch { }
            this.remoteScreenAudioSource = null;
        }
        store.screenShareGainNodes.delete(this.pcId);
        store.screenShareAudioSources.delete(this.pcId);
    }

    createPc() {
        const pc = new RTCPeerConnection({ iceServers: this.iceServers });
        this.pc = pc;
        store.pcs.set(this.pcId, pc);

        const generation = this.generation;

        pc.onicecandidate = (event) => {
            if (this.closed || this.pc !== pc || !event.candidate) return;
            sendSignal(this.userId, this.sessionId, {
                generation,
                candidate: event.candidate.toJSON()
            });
        };

        pc.onnegotiationneeded = () => {
            if (this.closed || this.pc !== pc) return;
            this.enqueue(() => this.negotiate(false));
        };

        const handleStateChange = () => {
            if (this.closed || this.pc !== pc) return;
            const cs = pc.connectionState;
            const ics = pc.iceConnectionState;
            console.log(`Peer [${this.pcId}] gen=${this.generation} conn=${cs} ice=${ics}`);
            updateCallUI();

            if (cs === 'connected' || ics === 'connected' || ics === 'completed') {
                this.clearTimers();
                this.recoveryAttempt = 0;
                updateVideoGrid();
            } else if (cs === 'failed' || ics === 'failed') {
                this.scheduleRecovery('failed', 0);
            } else if (cs === 'disconnected' || ics === 'disconnected') {
                this.scheduleRecovery('disconnected', DISCONNECTED_GRACE_MS);
            }
        };

        pc.onconnectionstatechange = handleStateChange;
        pc.oniceconnectionstatechange = handleStateChange;

        pc.onicecandidateerror = (event) => {
            if (event.errorCode !== 701) {
                console.warn(`ICE candidate error [${this.pcId}]: code=${event.errorCode} text=${event.errorText}`);
            }
        };

        pc.ontrack = (event) => {
            if (this.closed || this.pc !== pc) return;
            this.handleRemoteTrack(event);
        };

        this.attachLocalTracks();

        this.connectTimer = setTimeout(() => {
            this.connectTimer = null;
            if (!this.closed && this.pc === pc && !this.isConnected() && isPeerDesired(this.pcId)) {
                console.warn(`[${this.pcId}] Not connected after ${CONNECT_TIMEOUT_MS}ms, starting recovery`);
                this.scheduleRecovery('connect_timeout', 0);
            }
        }, CONNECT_TIMEOUT_MS);
    }

    attachLocalTracks() {
        if (!this.pc) return;

        if (store.localStream) {
            const audioTrack = store.localStream.getAudioTracks()[0];
            if (audioTrack) {
                this.senders.mic = this.pc.addTrack(audioTrack, store.localStream);
                configureAudioSender(this.senders.mic, this.pc);
            }
        }

        if (store.cameraEnabled && store.localCameraStream) {
            const camTrack = store.localCameraStream.getVideoTracks()[0];
            if (camTrack) {
                this.senders.camera = this.pc.addTrack(camTrack, store.localCameraStream);
                configureVideoSender(this.senders.camera, this.pc, 'camera');
            }
        }

        if (store.screenSharing && store.localVideoStream) {
            const screenTrack = store.localVideoStream.getVideoTracks()[0];
            if (screenTrack) {
                this.senders.screenVideo = this.pc.addTrack(screenTrack, store.localVideoStream);
                configureVideoSender(this.senders.screenVideo, this.pc, 'screen');
            }
            const screenAudio = store.localVideoStream.getAudioTracks()[0];
            if (screenAudio) {
                this.senders.screenAudio = this.pc.addTrack(screenAudio, store.localVideoStream);
                configureAudioSender(this.senders.screenAudio, this.pc);
            }
        }
    }

    enqueue(task) {
        this.signalChain = this.signalChain
            .then(() => {
                if (this.closed) return;
                return task();
            })
            .catch(err => {
                console.error(`Peer task error [${this.pcId}]:`, err);
            });
        return this.signalChain;
    }

    async negotiate(iceRestart = false) {
        const pc = this.pc;
        if (this.closed || !pc || pc.connectionState === 'closed') return;
        if (!isPeerDesired(this.pcId)) return;

        // Avoid initial glare by letting only the impolite peer send the very first offer
        if (this.polite && !pc.remoteDescription && !iceRestart) {
            return;
        }

        if (pc.signalingState !== 'stable') {
            this.needsNegotiation = true;
            return;
        }
        this.needsNegotiation = false;

        const generation = this.generation;
        this.makingOffer = true;
        try {
            const offer = await pc.createOffer({ iceRestart });
            if (this.closed || this.pc !== pc || generation !== this.generation) return;
            offer.sdp = optimizeOpusSdp(offer.sdp);
            await pc.setLocalDescription(offer);
            if (this.closed || this.pc !== pc || generation !== this.generation) return;
            sendSignal(this.userId, this.sessionId, {
                generation,
                sdp: pc.localDescription.toJSON()
            });
        } catch (e) {
            console.error(`Negotiation error [${this.pcId}]:`, e);
        } finally {
            this.makingOffer = false;
        }
    }

    scheduleRecovery(reason, delayMs) {
        if (this.closed || this.recoveryTimer || this.isConnected()) return;
        if (!isPeerDesired(this.pcId)) return;

        this.recoveryTimer = setTimeout(() => {
            this.recoveryTimer = null;
            if (this.closed || this.isConnected() || !isPeerDesired(this.pcId)) return;

            this.enqueue(async () => {
                if (this.closed || this.isConnected() || !isPeerDesired(this.pcId)) return;

                if (this.recoveryAttempt === 0) {
                    console.log(`[${this.pcId}] Attempting ICE restart (${reason})`);
                    this.recoveryAttempt += 1;
                    await this.negotiate(true);
                } else {
                    console.log(`[${this.pcId}] Escalating to full peer rebuild (${reason}, attempt=${this.recoveryAttempt})`);
                    this.recoveryAttempt += 1;
                    await this.rebuild(this.generation + 1, true);
                }

                const nextDelay = RECOVERY_BACKOFF_MS[Math.min(this.recoveryAttempt - 1, RECOVERY_BACKOFF_MS.length - 1)];
                this.scheduleRecovery('retry', nextDelay);
            });
        }, delayMs);
    }

    async rebuild(newGeneration, notifyRemote) {
        if (this.closed) return;
        this.generation = newGeneration;
        this.teardownPcOnly();
        if (notifyRemote) {
            sendSignal(this.userId, this.sessionId, {
                generation: this.generation,
                reset: true
            });
        }
        this.createPc();
        updateCallUI();
        updateVideoGrid();
        if (!this.polite) {
            await this.negotiate(false);
        }
    }

    handleSignal(data) {
        return this.enqueue(async () => {
            if (this.closed || !data) return;

            const incomingGen = typeof data.generation === 'number' ? data.generation : this.generation;
            if (incomingGen < this.generation) {
                return; // Discard stale signal from an older generation
            }

            if (data.reset) {
                if (incomingGen > this.generation) {
                    await this.rebuild(incomingGen, false);
                }
                return;
            }

            if (incomingGen > this.generation) {
                await this.rebuild(incomingGen, false);
            }

            const pc = this.pc;
            if (!pc || pc.connectionState === 'closed') return;

            if (data.sdp) {
                const description = new RTCSessionDescription(data.sdp);
                const readyForOffer =
                    !this.makingOffer &&
                    (pc.signalingState === 'stable' || this.isSettingRemoteAnswerPending);
                const offerCollision = description.type === 'offer' && !readyForOffer;

                this.ignoreOffer = !this.polite && offerCollision;
                if (this.ignoreOffer) {
                    this.pendingCandidates = [];
                    return;
                }

                this.isSettingRemoteAnswerPending = description.type === 'answer';
                try {
                    await pc.setRemoteDescription(description);
                    if (description.type === 'answer') {
                        this.ignoreOffer = false;
                    }
                } finally {
                    this.isSettingRemoteAnswerPending = false;
                }

                if (this.pendingCandidates.length > 0) {
                    const queued = this.pendingCandidates;
                    this.pendingCandidates = [];
                    for (const candidate of queued) {
                        try {
                            await pc.addIceCandidate(candidate);
                        } catch (e) {
                            if (!e.message?.includes('Unknown ufrag')) {
                                console.warn(`Failed to add queued ICE candidate [${this.pcId}]:`, e);
                            }
                        }
                    }
                }

                if (description.type === 'offer') {
                    const answer = await pc.createAnswer();
                    if (this.closed || this.pc !== pc) return;
                    answer.sdp = optimizeOpusSdp(answer.sdp);
                    await pc.setLocalDescription(answer);
                    if (this.closed || this.pc !== pc) return;
                    sendSignal(this.userId, this.sessionId, {
                        generation: this.generation,
                        sdp: pc.localDescription.toJSON()
                    });
                }

                this.pruneInactiveRemoteVideos();
                updateVideoGrid();

                if (this.needsNegotiation && pc.signalingState === 'stable') {
                    await this.negotiate(false);
                }
            } else if (data.candidate) {
                if (this.ignoreOffer) return;
                const candidate = new RTCIceCandidate(data.candidate);
                if (!pc.remoteDescription || !pc.remoteDescription.type) {
                    this.pendingCandidates.push(candidate);
                } else {
                    try {
                        await pc.addIceCandidate(candidate);
                    } catch (e) {
                        if (!e.message?.includes('Unknown ufrag')) {
                            console.warn(`Failed to add ICE candidate [${this.pcId}]:`, e);
                        }
                    }
                }
            }
        });
    }

    pruneInactiveRemoteVideos() {
        if (!this.pc || this.remoteVideoKeys.size === 0) return;
        const activeTrackIds = new Set();
        for (const transceiver of this.pc.getTransceivers()) {
            const track = transceiver.receiver?.track;
            if (
                track &&
                track.kind === 'video' &&
                track.readyState !== 'ended' &&
                transceiver.currentDirection !== 'inactive' &&
                transceiver.currentDirection !== 'sendonly'
            ) {
                activeTrackIds.add(track.id);
            }
        }
        for (const key of Array.from(this.remoteVideoKeys)) {
            const entry = store.remoteVideoStreams.get(key);
            if (!entry || !entry.track || !activeTrackIds.has(entry.track.id)) {
                this.remoteVideoKeys.delete(key);
                store.remoteVideoStreams.delete(key);
            }
        }
        if (this.remoteVideoKeys.size === 0) {
            this.cleanupScreenShareAudio();
        }
    }

    async handleRemoteTrack(event) {
        const track = event.track;
        const stream = event.streams[0] || new MediaStream([track]);

        if (track.kind === 'video') {
            const streamKey = `${this.pcId}:${track.id}`;
            this.remoteVideoKeys.add(streamKey);
            store.remoteVideoStreams.set(streamKey, {
                pcId: this.pcId,
                userId: this.userId,
                stream,
                track
            });
            updateVideoGrid();

            const removeVideo = () => {
                if (!this.remoteVideoKeys.has(streamKey)) return;
                this.remoteVideoKeys.delete(streamKey);
                store.remoteVideoStreams.delete(streamKey);
                if (this.remoteVideoKeys.size === 0) {
                    this.cleanupScreenShareAudio();
                }
                updateVideoGrid();
            };

            track.onended = removeVideo;
            stream.addEventListener('removetrack', (e) => {
                if (e.track === track) removeVideo();
            });
        } else if (track.kind === 'audio') {
            const isScreenAudio = stream.getVideoTracks().length > 0;
            if (isScreenAudio) {
                this.cleanupScreenShareAudio();
                try {
                    const ctx = await getAudioCtx();
                    if (this.closed) return;
                    const source = ctx.createMediaStreamSource(stream);
                    const gain = ctx.createGain();
                    gain.gain.value = 0; // Unmuted when viewing fullscreen
                    source.connect(gain);
                    gain.connect(ctx.destination);

                    this.remoteScreenAudioSource = source;
                    this.remoteScreenAudioGain = gain;
                    store.screenShareAudioSources.set(this.pcId, source);
                    store.screenShareGainNodes.set(this.pcId, gain);
                } catch (e) {
                    console.warn(`Failed to setup screen share audio [${this.pcId}]:`, e);
                }
                return;
            }

            // Voice audio: replace previous Web Audio nodes cleanly to avoid leaks
            if (this.remoteAudioGain) {
                try { this.remoteAudioGain.disconnect(); } catch { }
                this.remoteAudioGain = null;
            }
            if (this.remoteAudioSource) {
                try { this.remoteAudioSource.disconnect(); } catch { }
                this.remoteAudioSource = null;
            }

            let audio = this.remoteAudioEl || document.getElementById(`audio-${this.pcId}`);
            if (!audio) {
                audio = document.createElement('audio');
                audio.id = `audio-${this.pcId}`;
                audio.autoplay = true;
                document.body.appendChild(audio);
            }
            this.remoteAudioEl = audio;
            audio.srcObject = stream;
            audio.muted = true; // Output is routed through Web Audio GainNode

            audio.play().catch(() => {
                const resumeOnGesture = () => {
                    audio.play().catch(() => { });
                    document.removeEventListener('click', resumeOnGesture);
                    document.removeEventListener('keydown', resumeOnGesture);
                };
                document.addEventListener('click', resumeOnGesture);
                document.addEventListener('keydown', resumeOnGesture);
            });

            try {
                const ctx = await getAudioCtx();
                if (this.closed) return;
                const source = ctx.createMediaStreamSource(stream);
                const gain = ctx.createGain();
                source.connect(gain);
                gain.connect(ctx.destination);

                this.remoteAudioSource = source;
                this.remoteAudioGain = gain;
                store.audioSources.set(this.pcId, source);
                store.gainNodes.set(this.pcId, gain);
                this.applyAudioGain();
                updateCallUI();
            } catch (e) {
                console.warn(`Failed to setup voice audio [${this.pcId}]:`, e);
            }
        }
    }

    applyAudioGain() {
        if (!this.remoteAudioGain) return;
        if (store.isDeafened) {
            this.remoteAudioGain.gain.value = 0;
        } else {
            const vol = store.userVolumes[this.userId] !== undefined ? store.userVolumes[this.userId] : 1.0;
            this.remoteAudioGain.gain.value = sliderToGain(vol);
        }
    }

    setCameraStream(stream) {
        if (this.closed || !this.pc) return;
        if (this.senders.camera) {
            try { this.pc.removeTrack(this.senders.camera); } catch { }
            this.senders.camera = null;
        }
        if (stream) {
            const track = stream.getVideoTracks()[0];
            if (track) {
                this.senders.camera = this.pc.addTrack(track, stream);
                configureVideoSender(this.senders.camera, this.pc, 'camera');
            }
        }
    }

    setScreenStream(stream) {
        if (this.closed || !this.pc) return;
        if (this.senders.screenVideo) {
            try { this.pc.removeTrack(this.senders.screenVideo); } catch { }
            this.senders.screenVideo = null;
        }
        if (this.senders.screenAudio) {
            try { this.pc.removeTrack(this.senders.screenAudio); } catch { }
            this.senders.screenAudio = null;
        }
        if (stream) {
            const videoTrack = stream.getVideoTracks()[0];
            if (videoTrack) {
                this.senders.screenVideo = this.pc.addTrack(videoTrack, stream);
                configureVideoSender(this.senders.screenVideo, this.pc, 'screen');
            }
            const audioTrack = stream.getAudioTracks()[0];
            if (audioTrack) {
                this.senders.screenAudio = this.pc.addTrack(audioTrack, stream);
                configureAudioSender(this.senders.screenAudio, this.pc);
            }
        }
    }

    close() {
        if (this.closed) return;
        this.closed = true;
        this.teardownPcOnly();
    }
}

async function ensurePeerSession(userId, sessionId) {
    if (!store.inCall || !store.sessionId) return null;
    if (userId === store.user?.id) return null;

    const pcId = endpointId(userId, sessionId);
    const existing = peerSessions.get(pcId);
    if (existing && !existing.closed) return existing;

    const iceServers = await loadIceServers();
    if (!store.inCall || !isPeerDesired(pcId)) return null;

    const recheck = peerSessions.get(pcId);
    if (recheck && !recheck.closed) return recheck;

    const session = new PeerSession(userId, sessionId, iceServers);
    peerSessions.set(pcId, session);
    updateCallUI();
    return session;
}

export function handlePeerJoined(userId, sessionId) {
    if (!store.inCall || !store.callChannelId) return;
    ensurePeerSession(userId, sessionId);
}

export function handlePeerLeft(userId, sessionId) {
    const pcId = endpointId(userId, sessionId);
    const session = peerSessions.get(pcId);
    if (session) {
        session.close();
        peerSessions.delete(pcId);
        updateCallUI();
        updateVideoGrid();
    }
}

/**
 * Called when the WebSocket reconnects with a new session_id while still in a call.
 * Tears down stale peer connections so they rebuild cleanly against the new session_id.
 */
export function handleCallSessionReset() {
    for (const session of peerSessions.values()) {
        session.close();
    }
    peerSessions.clear();
    store.pcs.clear();
    store.remoteVideoStreams.clear();
    updateCallUI();
    updateVideoGrid();
}

export function reconcileCallPeers(channelId = store.callChannelId) {
    if (!store.inCall || !channelId || !store.sessionId) return;

    const callUsers = store.voiceUsers.get(channelId) || new Set();
    const desiredPeerIds = new Set(
        Array.from(callUsers).filter(cid => !cid.startsWith(`${store.user?.id}:`))
    );

    for (const [pcId, session] of Array.from(peerSessions.entries())) {
        if (!desiredPeerIds.has(pcId)) {
            session.close();
            peerSessions.delete(pcId);
        }
    }

    desiredPeerIds.forEach(pcId => {
        if (!peerSessions.has(pcId)) {
            const [userId, sessionId] = pcId.split(':');
            ensurePeerSession(userId, sessionId);
        }
    });

    updateCallUI();
    updateVideoGrid();
}

export async function handleSignal(userId, sessionId, data) {
    if (!store.inCall || !store.sessionId) return;
    if (userId === store.user?.id) return;

    const pcId = endpointId(userId, sessionId);
    let session = peerSessions.get(pcId);
    if (!session || session.closed) {
        // Ensure roster knows this peer if a signal arrived just ahead of voice_joined
        if (store.callChannelId) {
            if (!store.voiceUsers.has(store.callChannelId)) {
                store.voiceUsers.set(store.callChannelId, new Set());
            }
            store.voiceUsers.get(store.callChannelId).add(pcId);
        }
        session = await ensurePeerSession(userId, sessionId);
    }
    if (session && !session.closed) {
        await session.handleSignal(data);
    }
}

/**
 * Updates the visibility and content of the voice call user interface.
 */
export function updateCallUI() {
    const ch = store.channels.find(c => c.id === store.currentChannelId);
    if (!ch) return;
    const isVoice = ch.is_voice;

    const btnStart = $('#btnStartCall');
    const callUI = $('#callInterface');
    const participantsDiv = $('#callParticipants');

    if (!btnStart || !callUI || !participantsDiv) return;

    const voiceUsersHere = store.voiceUsers.get(store.currentChannelId) || new Set();

    if (store.inCall) {
        btnStart.style.display = 'none';
        callUI.style.display = 'flex';

        const callChan = store.channels.find(c => c.id === store.callChannelId);
        $('.call-status').textContent = (store.callChannelId === store.currentChannelId)
            ? 'Voice Connected'
            : `Voice Connected (${callChan?.name || 'Unknown'})`;

        const callUsersComposite = store.voiceUsers.get(store.callChannelId) || new Set();
        const callUsersSet = new Set();
        callUsersComposite.forEach(cid => callUsersSet.add(cid.split(':')[0]));
        if (store.user?.id) callUsersSet.add(store.user.id);

        const currentUids = Array.from(callUsersSet);
        participantsDiv.querySelectorAll('.call-participant-row').forEach(row => {
            const uid = row.dataset.uid;
            if (!currentUids.includes(uid)) {
                speakingMonitor.detach(uid);
                const singleton = $('#voiceVolumeControl');
                if (singleton && row.contains(singleton)) {
                    singleton.classList.remove('visible');
                    singleton.style.display = 'none';
                    document.body.appendChild(singleton);
                }
                row.remove();
            }
        });

        currentUids.forEach(uid => {
            let isConnected = uid === store.user?.id;
            if (!isConnected) {
                for (const session of peerSessions.values()) {
                    if (session.userId === uid && session.isConnected()) {
                        isConnected = true;
                        break;
                    }
                }
            }

            let row = participantsDiv.querySelector(`.call-participant-row[data-uid="${uid}"]`);
            const u = store.users.get(uid);
            if (!row) {
                row = el('div', { class: 'call-participant-row', 'data-uid': uid });

                const info = el('div', { class: 'call-participant-info' });
                const avatar = el('div', { class: 'avatar' });
                if (u && u.avatar_file_id) {
                    avatar.appendChild(el('img', { src: buildAvatarUrl(u.avatar_file_id) }));
                }
                info.appendChild(avatar);

                const usernameEl = el('div', { class: 'username' }, u?.username || uid);
                usernameEl.style.fontStyle = isConnected ? 'normal' : 'italic';
                info.appendChild(usernameEl);
                row.appendChild(info);

                if (uid !== store.user?.id) {
                    avatar.style.cursor = 'pointer';
                    avatar.onclick = () => {
                        const singleton = $('#voiceVolumeControl');
                        if (!singleton) return;

                        if (singleton.dataset.uid === uid && singleton.classList.contains('visible')) {
                            singleton.classList.remove('visible');
                            setTimeout(() => {
                                if (!singleton.classList.contains('visible')) {
                                    singleton.style.display = 'none';
                                }
                            }, 500);
                            return;
                        }

                        singleton.dataset.uid = uid;
                        row.appendChild(singleton);

                        const slider = singleton.querySelector('.volume-slider');
                        const label = singleton.querySelector('.volume-label');
                        const initialVol = store.userVolumes[uid] !== undefined ? store.userVolumes[uid] : 1.0;

                        slider.value = initialVol;
                        label.textContent = `${Math.round(initialVol * 100)}%`;

                        slider.oninput = () => {
                            const val = parseFloat(slider.value);
                            label.textContent = `${Math.round(val * 100)}%`;
                            store.userVolumes[uid] = val;
                            localStorage.setItem('stuffchat.user_volumes', JSON.stringify(store.userVolumes));

                            for (const session of peerSessions.values()) {
                                if (session.userId === uid) {
                                    session.applyAudioGain();
                                }
                            }
                        };

                        singleton.style.display = 'flex';
                        setTimeout(() => singleton.classList.add('visible'), 10);
                    };
                }

                participantsDiv.appendChild(row);
            } else {
                const avatar = row.querySelector('.avatar');
                const usernameEl = row.querySelector('.username');

                if (u && avatar) {
                    const img = avatar.querySelector('img');
                    if (u.avatar_file_id) {
                        const newUrl = buildAvatarUrl(u.avatar_file_id);
                        if (!img || img.src !== newUrl) {
                            avatar.replaceChildren(el('img', { src: newUrl, alt: u.username || 'avatar' }));
                        }
                    } else if (img) {
                        avatar.innerHTML = '';
                    }
                }
                if (usernameEl) {
                    if (u && usernameEl.textContent !== u.username) {
                        usernameEl.textContent = u.username;
                    }
                    usernameEl.style.fontStyle = isConnected ? 'normal' : 'italic';
                }
            }

            const avatar = row.querySelector('.avatar');
            if (uid === store.user?.id && store.localStream) {
                speakingMonitor.attach(uid, store.localStream, avatar);
            } else {
                for (const session of peerSessions.values()) {
                    if (session.userId === uid && session.remoteAudioEl?.srcObject) {
                        speakingMonitor.attach(uid, session.remoteAudioEl.srcObject, avatar);
                        break;
                    }
                }
            }
        });

        updateMuteButton();
        updateDeafenButton();
        updateCameraButton();
        updateScreenShareButton();
        const iconsDiv = $('#voiceCallParticipantsIcons');
        if (iconsDiv) iconsDiv.innerHTML = '';
    } else {
        callUI.style.display = 'none';
        speakingMonitor.clear();

        if (isVoice) {
            btnStart.style.display = 'block';
            btnStart.style.marginLeft = '6px';
            btnStart.innerHTML = voiceUsersHere.size > 0
                ? '<i class="bi bi-telephone-fill"></i>'
                : '<i class="bi bi-telephone"></i>';
            btnStart.className = voiceUsersHere.size > 0 ? 'iconbtn own' : 'iconbtn';

            const iconsDiv = $('#voiceCallParticipantsIcons');
            if (iconsDiv) {
                iconsDiv.innerHTML = '';
                if (voiceUsersHere.size > 0) {
                    const uniqueUids = new Set();
                    voiceUsersHere.forEach(cid => uniqueUids.add(cid.split(':')[0]));

                    uniqueUids.forEach(uid => {
                        const u = store.users.get(uid);
                        if (!u) return;
                        const icon = el('div', { class: 'participant-icon', title: u.username });
                        if (u.avatar_file_id) {
                            icon.appendChild(el('img', { src: buildAvatarUrl(u.avatar_file_id), alt: u.username }));
                        }
                        iconsDiv.appendChild(icon);
                    });
                }
            }
        } else {
            btnStart.style.display = 'none';
            const iconsDiv = $('#voiceCallParticipantsIcons');
            if (iconsDiv) iconsDiv.innerHTML = '';
        }
    }
}

export function toggleMute() {
    store.isMuted = !store.isMuted;
    if (store.localStream) {
        store.localStream.getAudioTracks().forEach(t => {
            t.enabled = !store.isMuted;
        });
    }
    updateMuteButton();
}

export function toggleDeafen() {
    store.isDeafened = !store.isDeafened;
    for (const session of peerSessions.values()) {
        session.applyAudioGain();
    }
    updateDeafenButton();
}

function updateMuteButton() {
    const btn = $('#btnMute');
    if (!btn) return;
    if (store.isMuted) {
        btn.classList.add('danger');
        btn.innerHTML = '<i class="bi bi-mic-mute-fill"></i>';
        btn.title = 'Unmute';
    } else {
        btn.classList.remove('danger');
        btn.innerHTML = '<i class="bi bi-mic"></i>';
        btn.title = 'Mute';
    }
}

function updateDeafenButton() {
    const btn = $('#btnDeafen');
    if (!btn) return;
    if (store.isDeafened) {
        btn.classList.add('danger');
        btn.innerHTML = '<i class="bi bi-volume-off-fill"></i>';
        btn.title = 'Undeafen';
    } else {
        btn.classList.remove('danger');
        btn.innerHTML = '<i class="bi bi-volume-up-fill"></i>';
        btn.title = 'Deafen';
    }
}

function updateCameraButton() {
    const btn = $('#btnCamera');
    if (!btn) return;
    if (store.cameraEnabled) {
        btn.classList.add('active');
        btn.title = 'Turn Off Camera';
        btn.innerHTML = '<i class="bi bi-camera-video-fill"></i>';
    } else {
        btn.classList.remove('active');
        btn.title = 'Turn On Camera';
        btn.innerHTML = '<i class="bi bi-camera-video"></i>';
    }
}

function updateScreenShareButton() {
    const btn = $('#btnScreenShare');
    if (!btn) return;
    if (store.screenSharing) {
        btn.classList.add('active');
        btn.title = 'Stop Sharing';
        btn.innerHTML = '<i class="bi bi-display-fill"></i>';
    } else {
        btn.classList.remove('active');
        btn.title = 'Share Screen';
        btn.innerHTML = '<i class="bi bi-display"></i>';
    }
}

export async function startCall() {
    if (store.inCall) return;
    if (!store.ws || store.ws.readyState !== WebSocket.OPEN) {
        alert('Not connected to server yet. Please wait a moment and try again.');
        return;
    }

    let stream;
    try {
        stream = await navigator.mediaDevices.getUserMedia({
            audio: {
                echoCancellation: store.echoCancellation,
                noiseSuppression: store.noiseSuppression,
                autoGainControl: store.autoGainControl
            },
            video: false
        });
    } catch (e) {
        console.error('Failed to get microphone media:', e);
        alert('Could not access microphone: ' + e.message);
        return;
    }

    store.localStream = stream;
    if (store.isMuted) {
        stream.getAudioTracks().forEach(t => { t.enabled = false; });
    }
    store.callChannelId = store.currentChannelId;
    store.inCall = true;

    await getAudioCtx();
    await loadIceServers();

    updateCallUI();
    activities.beginJoin(store.callChannelId);
    // Server replies with authoritative room_state which triggers reconcileCallPeers()
    store.ws.send(JSON.stringify({ type: 'join_call', channel_id: store.callChannelId }));
}

export function leaveCall() {
    if (!store.inCall) return;
    const channelId = store.callChannelId;
    store.inCall = false;
    activities.reset();
    playNotificationSound('leave');

    if (store.cameraEnabled) {
        stopCamera();
    }
    if (store.screenSharing) {
        stopScreenShare();
    }

    if (store.localStream) {
        store.localStream.getTracks().forEach(t => t.stop());
        store.localStream = null;
    }

    for (const session of peerSessions.values()) {
        session.close();
    }
    peerSessions.clear();
    store.pcs.clear();
    store.remoteVideoStreams.clear();
    speakingMonitor.clear();

    if (store.ws && store.ws.readyState === WebSocket.OPEN && channelId) {
        store.ws.send(JSON.stringify({ type: 'leave_call', channel_id: channelId }));
        if (channelId !== store.currentChannelId) {
            store.ws.send(JSON.stringify({ type: 'leave', channel_id: channelId }));
        }
    }

    store.callChannelId = null;
    sharePlay.reset();
    updateCallUI();
    updateVideoGrid();
}

export async function startCamera() {
    if (!store.inCall || store.cameraEnabled) return;

    let stream;
    try {
        stream = await navigator.mediaDevices.getUserMedia({
            video: {
                width: { ideal: 1280 },
                height: { ideal: 720 },
                frameRate: { ideal: 30 }
            },
            audio: false
        });
    } catch (e) {
        console.error('Failed to access camera:', e);
        alert('Could not access camera: ' + e.message);
        return;
    }

    if (!store.inCall) {
        stream.getTracks().forEach(t => t.stop());
        return;
    }

    store.localCameraStream = stream;
    store.cameraEnabled = true;

    const videoTrack = stream.getVideoTracks()[0];
    if (videoTrack) {
        videoTrack.onended = () => stopCamera();
    }

    for (const session of peerSessions.values()) {
        session.setCameraStream(stream);
    }

    updateCameraButton();
    updateVideoGrid();
}

export function stopCamera() {
    if (!store.cameraEnabled && !store.localCameraStream) return;

    for (const session of peerSessions.values()) {
        session.setCameraStream(null);
    }

    if (store.localCameraStream) {
        store.localCameraStream.getTracks().forEach(t => t.stop());
        store.localCameraStream = null;
    }
    store.cameraEnabled = false;

    updateCameraButton();
    updateVideoGrid();
}

export function toggleCamera() {
    if (store.cameraEnabled) {
        stopCamera();
    } else {
        startCamera();
    }
}

export async function startScreenShare() {
    if (!store.inCall || store.screenSharing) return;

    if (window.electronAPI?.isElectron) {
        setupElectronSourcePicker();
    }

    let stream;
    try {
        stream = await navigator.mediaDevices.getDisplayMedia({
            video: {
                cursor: 'always',
                frameRate: { ideal: 60 }
            },
            audio: true
        });
    } catch (e) {
        console.error('Failed to get screen share:', e);
        return;
    }

    if (!store.inCall) {
        stream.getTracks().forEach(t => t.stop());
        return;
    }

    store.localVideoStream = stream;
    store.screenSharing = true;

    const videoTrack = stream.getVideoTracks()[0];
    if (videoTrack && 'contentHint' in videoTrack) {
        videoTrack.contentHint = 'motion';
    }
    if (videoTrack) {
        videoTrack.onended = () => stopScreenShare();
    }

    for (const session of peerSessions.values()) {
        session.setScreenStream(stream);
    }

    updateScreenShareButton();
    updateVideoGrid();
}

export function stopScreenShare() {
    if (!store.screenSharing && !store.localVideoStream) return;

    for (const session of peerSessions.values()) {
        session.setScreenStream(null);
    }

    if (store.localVideoStream) {
        store.localVideoStream.getTracks().forEach(t => t.stop());
        store.localVideoStream = null;
    }
    store.screenSharing = false;

    updateScreenShareButton();
    updateVideoGrid();
}

function setupElectronSourcePicker() {
    if (!window.electronAPI?.onSelectSource) return;

    window.electronAPI.onSelectSource((sources) => {
        const modal = $('#sourcePickerModal');
        const grid = $('#sourcePickerGrid');
        if (!modal || !grid) return;

        grid.innerHTML = '';
        sources.forEach(source => {
            const item = el('div', { class: 'source-picker-item' });
            const img = el('img', { src: source.thumbnail, alt: source.name });
            const name = el('div', { class: 'source-name' }, source.name);
            item.appendChild(img);
            item.appendChild(name);

            item.onclick = () => {
                window.electronAPI.selectSource(source.id);
                modal.classList.add('hidden');
            };

            grid.appendChild(item);
        });

        modal.classList.remove('hidden');

        const closeBtn = $('#btnCloseSourcePicker');
        if (closeBtn) {
            closeBtn.onclick = () => {
                modal.classList.add('hidden');
                window.electronAPI.selectSource(null);
            };
        }

        const backdrop = modal.querySelector('.modal-backdrop');
        if (backdrop) {
            backdrop.onclick = () => {
                modal.classList.add('hidden');
                window.electronAPI.selectSource(null);
            };
        }
    });
}

export function updateVideoGrid() {
    const grid = $('#videoGrid');
    if (!grid) return;

    grid.innerHTML = '';

    if (store.localCameraStream && store.cameraEnabled) {
        const tile = createVideoTile('local-camera', null, store.localCameraStream, store.user?.username || 'You');
        tile.classList.add('local', 'local-camera');
        grid.appendChild(tile);
    }

    if (store.localVideoStream && store.screenSharing) {
        const tile = createVideoTile('local-screen', null, store.localVideoStream, store.user?.username || 'You');
        tile.classList.add('local');
        grid.appendChild(tile);
    }

    for (const [streamKey, entry] of Array.from(store.remoteVideoStreams.entries())) {
        if (!entry?.track || entry.track.readyState === 'ended') {
            store.remoteVideoStreams.delete(streamKey);
            continue;
        }
        const user = store.users.get(entry.userId);
        const username = user?.username || entry.userId;
        const tile = createVideoTile(streamKey, entry.pcId, entry.stream, username);
        grid.appendChild(tile);
    }
}

function createVideoTile(streamKey, pcId, stream, username) {
    const tile = el('div', { class: 'video-tile', 'data-stream-id': streamKey });
    const video = el('video', { autoplay: true, playsinline: true, muted: true });

    const videoOnlyStream = new MediaStream(stream.getVideoTracks());
    video.srcObject = videoOnlyStream;

    tile.appendChild(video);
    tile.appendChild(el('div', { class: 'video-label' }, username));
    tile.onclick = () => toggleVideoFullscreen(streamKey, pcId, stream, username);

    return tile;
}

export function toggleVideoFullscreen(streamKey, pcId, stream, username) {
    const overlay = $('#videoFullscreen');
    if (!overlay) return;

    if (overlay.classList.contains('hidden')) {
        overlay.innerHTML = '';

        const videoOnlyStream = new MediaStream(stream.getVideoTracks());
        const video = el('video', { autoplay: true, playsinline: true, muted: true });
        video.srcObject = videoOnlyStream;
        overlay.appendChild(video);

        const gainNode = pcId ? store.screenShareGainNodes.get(pcId) : null;
        if (pcId && gainNode) {
            const [userId] = pcId.split(':');
            const initialVol = store.screenShareVolumes[userId] !== undefined ? store.screenShareVolumes[userId] : 1.0;

            const volumeControl = el('div', { class: 'fullscreen-volume-control' });
            const volumeIcon = el('i', { class: 'bi bi-volume-up-fill volume-icon' });
            const volumeSlider = el('input', {
                type: 'range',
                class: 'fullscreen-volume-slider',
                min: '0',
                max: '2',
                step: '0.01',
                value: String(initialVol)
            });
            const volumeLabel = el('span', { class: 'fullscreen-volume-label' }, `${Math.round(initialVol * 100)}%`);

            volumeControl.appendChild(volumeIcon);
            volumeControl.appendChild(volumeSlider);
            volumeControl.appendChild(volumeLabel);
            overlay.appendChild(volumeControl);

            volumeControl.onclick = (e) => e.stopPropagation();

            volumeSlider.oninput = () => {
                const val = parseFloat(volumeSlider.value);
                volumeLabel.textContent = `${Math.round(val * 100)}%`;
                gainNode.gain.value = sliderToGain(val);
                store.screenShareVolumes[userId] = val;
                localStorage.setItem('stuffchat.screenshare_volumes', JSON.stringify(store.screenShareVolumes));
            };

            overlay.onmousemove = (e) => {
                const rect = overlay.getBoundingClientRect();
                const inRightHalf = (e.clientX - rect.left) > rect.width / 2;
                const inBottomHalf = (e.clientY - rect.top) > rect.height / 2;
                volumeControl.classList.toggle('visible', inRightHalf && inBottomHalf);
            };

            overlay.onmouseleave = () => {
                volumeControl.classList.remove('visible');
            };

            gainNode.gain.value = sliderToGain(initialVol);
        }

        overlay.classList.remove('hidden');

        overlay.onclick = () => {
            overlay.classList.add('hidden');
            overlay.innerHTML = '';
            overlay.onmousemove = null;
            overlay.onmouseleave = null;
            if (pcId) {
                const gn = store.screenShareGainNodes.get(pcId);
                if (gn) gn.gain.value = 0;
            }
        };
    } else {
        overlay.classList.add('hidden');
        overlay.innerHTML = '';
        overlay.onmousemove = null;
        overlay.onmouseleave = null;
        if (pcId) {
            const gn = store.screenShareGainNodes.get(pcId);
            if (gn) gn.gain.value = 0;
        }
    }
}
