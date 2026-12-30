// e2e.js —— 端到端加密（照 Alma 的 relayE2E 同构实现）
// 同一份代码在 Node（宿主/中继测试）和浏览器（手机端）里跑：
//   - 安全上下文（Node、https、localhost）用 WebCrypto（crypto.subtle）
//   - 非安全上下文（http://<局域网IP> 的手机浏览器）crypto.subtle 不可用，
//     自动退回 web/vendor/noble.js 里的纯 JS 实现（同样的曲线/哈希/AEAD）
//
// 握手（一条 WebSocket 上）：
//   initiator（手机）                      responder（PC 宿主）
//   ── hi {epk_i, n_i, bin:1} ──────────▶
//                                    generate epk_r; dh = ECDH(sk_r, epk_i)
//                                    keys = KDF(dh, code, transcript)
//   ◀──────── hi {epk_r, n_r, cr, bin:1} ─   cr = confirm tag（证明对方也懂 code）
//   验 cr；不对 → 中止
//   ── ok {ci} ─────────────────────────▶  验 ci
//   ═══════════════ AEAD 数据帧 ═══════════════
//   P-256 ECDH；HKDF-SHA256，salt = UTF-8(code)；
//   info = "c2s|" / "s2c|" / "confirm-r|" / "confirm-i|" + transcript(sha256)；
//   AES-256-GCM；帧 = IV(12B = 4×0x00 ‖ counter BE64) ‖ 密文 ‖ tag(16B)；每方向独立计数器，
//   接收侧滑动窗口 1024 防重放。
//
// 内层帧（明文）：JSON（控制消息），或 0x00 | u32 BE headerLen | header JSON | payload（带二进制 b 的屏幕帧）

export const PROTOCOL = 'ailauncher-direct-e2e/v1';
const CURVE = 'P-256';
const HKDF_HASH = 'SHA-256';
const AES = 'AES-GCM';

const enc = new TextEncoder();
const dec = new TextDecoder();

export function b64uEncode(bytes) {
  let binary = '';
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

export function b64uDecode(text) {
  const padded = text.replace(/-/g, '+').replace(/_/g, '/');
  const binary = atob(padded + '='.repeat((4 - (padded.length % 4)) % 4));
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return bytes;
}

export function concat(...parts) {
  let total = 0;
  for (const p of parts) total += p.length;
  const out = new Uint8Array(total);
  let offset = 0;
  for (const p of parts) { out.set(p, offset); offset += p.length; }
  return out;
}

export function timingSafeEqual(a, b) {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a[i] ^ b[i];
  return diff === 0;
}

export function randomBytes(n) {
  const a = new Uint8Array(n);
  globalThis.crypto.getRandomValues(a);
  return a;
}

/* ------------------------------------------------------------------ 后端选择 */

let _backend = null;

export function cryptoBackendName() {
  if (globalThis.crypto && globalThis.crypto.subtle) return 'webcrypto';
  if (globalThis.__pcremoteNoble) return 'noble';
  return 'none';
}

function backend() {
  if (_backend) return _backend;
  if (globalThis.crypto && globalThis.crypto.subtle) _backend = webcryptoBackend();
  else if (globalThis.__pcremoteNoble) _backend = nobleBackend();
  else throw new Error('没有可用的加密后端（需要 crypto.subtle 或 vendor/noble.js）');
  return _backend;
}

/* ------------------------------------------------ WebCrypto 后端（Node / https） */

function webcryptoBackend() {
  const subtle = globalThis.crypto.subtle;
  const ab = u8 => u8.buffer.slice(u8.byteOffset, u8.byteOffset + u8.byteLength);

  async function hkdfBits(dhKey, salt, info, bits) {
    return new Uint8Array(await subtle.deriveBits({ name: 'HKDF', hash: HKDF_HASH, salt: ab(salt), info: ab(info) }, dhKey, bits));
  }

  return {
    name: 'webcrypto',
    async genEphemeral() {
      const pair = await subtle.generateKey({ name: 'ECDH', namedCurve: CURVE }, false, ['deriveBits']);
      const pub = new Uint8Array(await subtle.exportKey('raw', pair.publicKey));
      return { priv: pair.privateKey, pub };
    },
    async derive(priv, peerPub, code, initPub, respPub, initNonce, respNonce) {
      const peerKey = await subtle.importKey('raw', ab(peerPub), { name: 'ECDH', namedCurve: CURVE }, false, []);
      const shared = await subtle.deriveBits({ name: 'ECDH', public: peerKey }, priv, 256);
      const dhKey = await subtle.importKey('raw', shared, 'HKDF', false, ['deriveBits']);
      const transcriptInput = concat(enc.encode(PROTOCOL), initPub, respPub, initNonce, respNonce);
      const transcript = new Uint8Array(await subtle.digest(HKDF_HASH, ab(transcriptInput)));
      const salt = enc.encode(code);
      const mk = async label => importKeyAes(await hkdfBits(dhKey, salt, concat(enc.encode(label), transcript), 256));
      const cr = await hkdfBits(dhKey, salt, concat(enc.encode('confirm-r|'), transcript), 256);
      const ci = await hkdfBits(dhKey, salt, concat(enc.encode('confirm-i|'), transcript), 256);
      const c2s = await mk('c2s|');
      const s2c = await mk('s2c|');
      return { c2s, s2c, confirmResponder: cr, confirmInitiator: ci, keyType: 'webcrypto' };
    },
    async seal(key, counter, pt) {
      const nonce = nonceFromCounter(counter);
      const ct = new Uint8Array(await subtle.encrypt({ name: AES, iv: ab(nonce) }, key, ab(pt)));
      return concat(nonce, ct);
    },
    async open(key, frame) {
      const nonce = frame.subarray(0, 12);
      const ct = frame.subarray(12);
      const pt = await subtle.decrypt({ name: AES, iv: ab(nonce) }, key, ab(ct));
      return new Uint8Array(pt);
    },
    async routingToken(code) {
      const k = await subtle.importKey('raw', enc.encode(code), 'HKDF', false, ['deriveBits']);
      const bits = await subtle.deriveBits({ name: 'HKDF', hash: HKDF_HASH, salt: enc.encode(`${PROTOCOL}/routing`), info: new Uint8Array(0) }, k, 128);
      return b64uEncode(new Uint8Array(bits));
    },
    async proof(code, nonce) {
      const k = await subtle.importKey('raw', enc.encode(code), { name: 'HMAC', hash: HKDF_HASH }, false, ['sign']);
      const mac = await subtle.sign('HMAC', k, ab(concat(enc.encode('pcremote-pairing-replaced'), nonce)));
      return b64uEncode(new Uint8Array(mac));
    },
    async check(code, nonce) {
      const digest = await subtle.digest(HKDF_HASH, ab(concat(enc.encode('pcremote-pairing-check|'), enc.encode(code), nonce)));
      return b64uEncode(new Uint8Array(digest));
    },
  };
  async function importKeyAes(raw) {
    return subtle.importKey('raw', ab(raw), AES, false, ['encrypt', 'decrypt']);
  }
}

/* ------------------------------------------ 纯 JS 后端（非安全上下文的浏览器） */

function nobleBackend() {
  const N = globalThis.__pcremoteNoble;

  return {
    name: 'noble',
    async genEphemeral() {
      const priv = N.p256.utils.randomPrivateKey();
      const pub = N.p256.getPublicKey(priv, false);
      return { priv, pub };
    },
    async derive(priv, peerPub, code, initPub, respPub, initNonce, respNonce) {
      const shared = N.p256.getSharedSecret(priv, peerPub, false).subarray(1, 33); // x 坐标 32B
      const transcript = N.sha256(concat(enc.encode(PROTOCOL), initPub, respPub, initNonce, respNonce));
      const salt = enc.encode(code);
      const k = label => N.hkdf(N.sha256, shared, salt, concat(enc.encode(label), transcript), 32);
      return {
        c2s: k('c2s|'),
        s2c: k('s2c|'),
        confirmResponder: k('confirm-r|'),
        confirmInitiator: k('confirm-i|'),
        keyType: 'noble',
      };
    },
    async seal(key, counter, pt) {
      const nonce = nonceFromCounter(counter);
      const ct = N.gcm(key, nonce).encrypt(pt);
      return concat(nonce, ct);
    },
    async open(key, frame) {
      const nonce = frame.subarray(0, 12);
      const ct = frame.subarray(12);
      try {
        return N.gcm(key, nonce).decrypt(ct);
      } catch (e) {
        throw new Error('AEAD 校验失败');
      }
    },
    async routingToken(code) {
      const bits = N.hkdf(N.sha256, enc.encode(code), enc.encode(`${PROTOCOL}/routing`), new Uint8Array(0), 16);
      return b64uEncode(bits);
    },
    async proof(code, nonce) {
      const mac = N.hmac(N.sha256, enc.encode(code), concat(enc.encode('pcremote-pairing-replaced'), nonce));
      return b64uEncode(mac);
    },
    async check(code, nonce) {
      return b64uEncode(N.sha256(concat(enc.encode('pcremote-pairing-check|'), enc.encode(code), nonce)));
    },
  };
}

/* ------------------------------------------------------------ 流 / 重放窗口 */

function nonceFromCounter(counter) {
  const nonce = new Uint8Array(12);
  const view = new DataView(nonce.buffer);
  view.setBigUint64(4, counter); // 前 4 字节保持 0
  return nonce;
}

export const REPLAY_WINDOW = 1024;

export class ReplayWindow {
  constructor() {
    this.next = 0n;
    this.seen = new Uint32Array(REPLAY_WINDOW / 32);
  }
  fresh(c) {
    if (c >= this.next) return true;
    if (this.next - c > BigInt(REPLAY_WINDOW)) return false;
    const i = Number(c % BigInt(REPLAY_WINDOW));
    return (this.seen[i >>> 5] & (1 << (i & 31))) === 0;
  }
  accept(c) {
    if (c >= this.next) {
      const skipped = c - this.next;
      if (skipped >= BigInt(REPLAY_WINDOW)) {
        this.seen.fill(0);
      } else {
        let i = Number(this.next % BigInt(REPLAY_WINDOW));
        for (let n = Number(skipped); n > 0; n--) {
          this.seen[i >>> 5] &= ~(1 << (i & 31));
          i = (i + 1) % REPLAY_WINDOW;
        }
      }
      this.next = c + 1n;
    }
    const i = Number(c % BigInt(REPLAY_WINDOW));
    this.seen[i >>> 5] |= 1 << (i & 31);
  }
}

export function frameCounter(frame) {
  return new DataView(frame.buffer, frame.byteOffset + 4, 8).getBigUint64(0);
}

const FRAME_MIN = 12 + 16;

/** 一个方向的 AES-GCM 流（自己发用 counter++，收用滑动窗口） */
export class AeadStream {
  constructor(key) {
    this.key = key;
    this.counter = 0n;
    this.window = new ReplayWindow();
    this.backend = backend();
  }
  async seal(plaintext) {
    return this.backend.seal(this.key, this.counter++, plaintext);
  }
  async open(frame) {
    if (frame.length < FRAME_MIN) throw new Error('E2E 帧太短');
    const counter = frameCounter(frame);
    if (!this.window.fresh(counter)) return null; // 重放/太旧：丢掉，不杀会话
    const pt = await this.backend.open(this.key, frame);
    if (!this.window.fresh(counter)) return null;
    this.window.accept(counter);
    return pt;
  }
}

/* ------------------------------------------------------------ 内层帧编解码 */

const MARKER = 0x00;

export function encodeInnerFrame(frame, binary) {
  const b = frame.b;
  const bytes = b instanceof Uint8Array ? b : ArrayBuffer.isView(b) ? new Uint8Array(b.buffer, b.byteOffset, b.byteLength) : null;
  if (bytes && binary) {
    const header = { ...frame };
    delete header.b;
    header.$ = 'b';
    const head = enc.encode(JSON.stringify(header));
    const out = new Uint8Array(5 + head.length + bytes.length);
    out[0] = MARKER;
    new DataView(out.buffer).setUint32(1, head.length);
    out.set(head, 5);
    out.set(bytes, 5 + head.length);
    return out;
  }
  if (bytes) return enc.encode(JSON.stringify({ ...frame, b: b64uEncode(bytes) }));
  return enc.encode(JSON.stringify(frame));
}

export function decodeInnerFrame(plaintext) {
  if (plaintext.length > 0 && plaintext[0] === MARKER) {
    if (plaintext.length < 5) throw new Error('E2E 内层帧头截断');
    const view = new DataView(plaintext.buffer, plaintext.byteOffset, plaintext.byteLength);
    const headLen = view.getUint32(1);
    if (5 + headLen > plaintext.length) throw new Error('E2E 内层帧头截断');
    const frame = JSON.parse(dec.decode(plaintext.subarray(5, 5 + headLen)));
    const field = frame.$;
    delete frame.$;
    const payload = plaintext.slice(5 + headLen);
    if (field === 's') frame.s = dec.decode(payload);
    else frame.b = payload;
    return frame;
  }
  const frame = JSON.parse(dec.decode(plaintext));
  if (typeof frame.b === 'string') frame.b = b64uDecode(frame.b);
  return frame;
}

/* ------------------------------------------------------------ 会话状态机 */

export const PAIRING_REPLACED = 'pairing-replaced';
export const PAIRING_REPLACED_ERROR = 'PAIRING_REPLACED';

export class E2ESession {
  constructor(opts) {
    this.role = opts.role; // 'initiator'（手机）| 'responder'（PC）
    this.code = opts.code;
    this.send = opts.send;
    this.onReady = opts.onReady || (() => {});
    this.onFrame = opts.onFrame || (() => {});
    this.onError = opts.onError || (() => {});
    this.offerBinary = opts.binaryFrames !== false;
    this.binary = false;
    this.retired = !!opts.retired;

    this.eph = null;
    this.myNonce = randomBytes(16);
    this.keys = null;
    this.sendStream = null;
    this.recvStream = null;
    this.state = 'init';
    this.outbox = [];
    this.outgoing = Promise.resolve();
    this.incoming = Promise.resolve();
  }

  isReady() { return this.state === 'ready'; }
  usesBinaryFrames() { return this.binary; }

  async start() {
    if (this.role !== 'initiator' || this.state !== 'init') return;
    const bk = backend();
    this.eph = await bk.genEphemeral();
    this.state = 'await-hi';
    const hi = { t: 'hi', epk: b64uEncode(this.eph.pub), n: b64uEncode(this.myNonce) };
    if (this.offerBinary) hi.bin = 1;
    // k：配对码校验摘要（sha256("pcremote-pairing-check|" ‖ code ‖ nonce)），
    // 只用于让宿主在换码后认出「这是拿旧码来的手机」并回 pairing-replaced；配对码本身是 256-bit 随机数，不可爆破
    hi.k = await bk.check(this.code, this.myNonce);
    this.send(JSON.stringify(hi));
  }

  sendFrame(frame) {
    if (this.state === 'failed') return Promise.resolve();
    if (this.state !== 'ready' || !this.sendStream) {
      this.outbox.push(frame);
      return Promise.resolve();
    }
    const work = this.outgoing.then(async () => {
      if (this.state === 'failed' || !this.sendStream) throw new Error('E2E 会话已失败');
      const sealed = await this.sendStream.seal(encodeInnerFrame(frame, this.binary));
      this.send(sealed);
    });
    this.outgoing = work.catch(err => this.fail(err instanceof Error ? err.message : String(err)));
    return work;
  }

  onMessage(data) {
    this.incoming = this.incoming.then(() => this.consume(data));
    return this.incoming;
  }

  async consume(data) {
    if (this.state === 'failed') return;
    try {
      if (typeof data === 'string') {
        await this.onHandshake(JSON.parse(data));
      } else {
        if (!this.recvStream) return;
        const plaintext = await this.recvStream.open(data);
        if (!plaintext) return; // 重放帧
        this.onFrame(decodeInnerFrame(plaintext));
      }
    } catch (err) {
      this.fail(err instanceof Error ? err.message : String(err));
    }
  }

  async onHandshake(msg) {
    const bk = backend();

    if (this.role === 'responder' && msg.t === 'hi' && this.state === 'init' && this.retired) {
      const proof = await bk.proof(this.code, b64uDecode(String(msg.n)));
      this.send(JSON.stringify({ t: 'err', message: PAIRING_REPLACED, proof }));
      this.fail(PAIRING_REPLACED);
      return;
    }

    if (this.role === 'responder' && msg.t === 'hi' && this.state === 'init') {
      const peerPub = b64uDecode(String(msg.epk));
      const peerNonce = b64uDecode(String(msg.n));
      this.binary = this.offerBinary && msg.bin === 1;
      this.eph = await bk.genEphemeral();
      this.keys = await bk.derive(this.eph.priv, peerPub, this.code, peerPub, this.eph.pub, peerNonce, this.myNonce);
      this.state = 'await-ok';
      const hi = {
        t: 'hi', epk: b64uEncode(this.eph.pub), n: b64uEncode(this.myNonce),
        cr: b64uEncode(this.keys.confirmResponder),
      };
      if (this.binary) hi.bin = 1;
      this.send(JSON.stringify(hi));
      return;
    }

    if (this.role === 'initiator' && msg.t === 'hi' && this.state === 'await-hi') {
      const peerPub = b64uDecode(String(msg.epk));
      const peerNonce = b64uDecode(String(msg.n));
      this.binary = this.offerBinary && msg.bin === 1;
      this.keys = await bk.derive(this.eph.priv, peerPub, this.code, this.eph.pub, peerPub, this.myNonce, peerNonce);
      if (!timingSafeEqual(b64uDecode(String(msg.cr || '')), this.keys.confirmResponder)) {
        this.send(JSON.stringify({ t: 'err', message: 'auth-failed' }));
        this.fail('配对码不对，或有人在中间篡改');
        return;
      }
      this.send(JSON.stringify({ t: 'ok', ci: b64uEncode(this.keys.confirmInitiator) }));
      this.sendStream = new AeadStream(this.keys.c2s);
      this.recvStream = new AeadStream(this.keys.s2c);
      await this.markReady();
      return;
    }

    if (this.role === 'responder' && msg.t === 'ok' && this.state === 'await-ok') {
      if (!timingSafeEqual(b64uDecode(String(msg.ci || '')), this.keys.confirmInitiator)) {
        this.fail('握手确认校验失败');
        return;
      }
      this.sendStream = new AeadStream(this.keys.s2c);
      this.recvStream = new AeadStream(this.keys.c2s);
      await this.markReady();
      return;
    }

    if (msg.t === 'err') {
      if (this.role === 'initiator' && msg.message === PAIRING_REPLACED && typeof msg.proof === 'string') {
        const expected = await bk.proof(this.code, this.myNonce);
        if (timingSafeEqual(b64uDecode(msg.proof), b64uDecode(expected))) {
          this.fail(PAIRING_REPLACED_ERROR);
          return;
        }
      }
      this.fail('对方拒绝握手：' + String(msg.message || 'unknown'));
      return;
    }

    this.fail('握手消息不按预期：' + String(msg.t));
  }

  async markReady() {
    this.state = 'ready';
    this.onReady();
    const queued = this.outbox;
    this.outbox = [];
    for (const frame of queued) await this.sendFrame(frame);
  }

  fail(message) {
    if (this.state === 'failed') return;
    this.state = 'failed';
    this.onError(message);
  }
}

/* ------------------------------------------------------------ 便捷函数 */

export async function deriveRoutingToken(code) {
  return backend().routingToken(code);
}

export async function pairingReplacedProof(code, nonce) {
  return backend().proof(code, nonce);
}

/** 配对码校验摘要：sha256("pcremote-pairing-check|" ‖ code ‖ nonce)，让宿主认出拿旧码来的手机 */
export async function pairingCheck(code, nonce) {
  return backend().check(code, nonce);
}

/** 生成 128-bit 配对码（base64url，22 字符，无 '='），与短链接的 16 字节密钥一致 */
export function generateCode() {
  return b64uEncode(randomBytes(16));
}