//! v2.0.0 手机远程控制：端到端加密（与手机端 `web/e2e.js` 完全同构，协议串 `ailauncher-direct-e2e/v1`）。
//!
//! 握手（一条 WebSocket 上）：
//!   initiator（手机）                      responder（PC 宿主）
//!   ── hi {epk_i, n_i, bin:1, k} ──────▶
//!                                    generate epk_r; dh = ECDH(sk_r, epk_i)
//!                                    keys = KDF(dh, code, transcript)
//!   ◀──────── hi {epk_r, n_r, cr, bin:1} ─   cr = confirm tag（证明对方也懂 code）
//!   验 cr；不对 → 中止
//!   ── ok {ci} ─────────────────────────▶  验 ci
//!   ═══════════════ AEAD 数据帧 ═══════════════
//! P-256 ECDH；HKDF-SHA256，salt = UTF-8(code)；
//! info = "c2s|" / "s2c|" / "confirm-r|" / "confirm-i|" + transcript(sha256)；
//! AES-256-GCM；帧 = IV(12B = 4×0x00 ‖ counter BE64) ‖ 密文 ‖ tag(16B)；每方向独立计数器，
//! 接收侧滑动窗口 1024 防重放。
//!
//! 内层帧（明文）：JSON（控制消息），或 0x00 | u32 BE headerLen | header JSON | payload（屏幕帧 JPEG）。

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use p256::elliptic_curve::sec1::ToEncodedPoint;
use sha2::{Digest, Sha256};

pub const PROTOCOL: &str = "ailauncher-direct-e2e/v1";
pub const REPLAY_WINDOW: u64 = 1024;
pub const PAIRING_REPLACED: &str = "pairing-replaced";
pub const PAIRING_REPLACED_ERROR: &str = "PAIRING_REPLACED";

pub fn b64u_encode(b: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(b)
}

pub fn b64u_decode(s: &str) -> Result<Vec<u8>, String> {
    let t = s.trim().trim_end_matches('=');
    URL_SAFE_NO_PAD.decode(t).map_err(|e| format!("base64url: {e}"))
}

pub fn random_bytes(n: usize) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; n];
    getrandom::getrandom(&mut buf).map_err(|e| format!("系统随机数失败：{e}"))?;
    Ok(buf)
}

/// 生成 128-bit 配对码（base64url，22 字符，无 '='）。短链接按 16 字节二进制打包。
pub fn generate_code() -> Result<String, String> {
    Ok(b64u_encode(&random_bytes(16)?))
}

pub fn timing_safe_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// 配对码校验摘要：sha256("pcremote-pairing-check|" ‖ code ‖ nonce)，让宿主认出拿旧码来的手机。
pub fn pairing_check(code: &str, nonce: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(b"pcremote-pairing-check|");
    h.update(code.as_bytes());
    h.update(nonce);
    b64u_encode(&h.finalize())
}

/// 换码证明：HMAC-SHA256(key=code, "pcremote-pairing-replaced" ‖ nonce)。
pub fn pairing_proof(code: &str, nonce: &[u8]) -> String {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(code.as_bytes()).expect("hmac key");
    mac.update(b"pcremote-pairing-replaced");
    mac.update(nonce);
    b64u_encode(&mac.finalize().into_bytes())
}

/// HKDF-SHA256(ikm=code, salt="ailauncher-direct-e2e/v1/routing", info="") → 16B → b64u。直连链路不使用这个令牌。
pub fn routing_token(code: &str) -> String {
    let hk = Hkdf::<Sha256>::new(Some(format!("{PROTOCOL}/routing").as_bytes()), code.as_bytes());
    let mut out = [0u8; 16];
    hk.expand(&[], &mut out).expect("hkdf routing");
    b64u_encode(&out)
}

/* ------------------------------------------------------------------ ECDH */

pub struct EphKey {
    sk: p256::SecretKey,
    pub_bytes: Vec<u8>, // 65B 未压缩点
}

fn gen_ephemeral() -> Result<EphKey, String> {
    for _ in 0..16 {
        let b = random_bytes(32)?;
        if let Ok(sk) = p256::SecretKey::from_slice(&b) {
            let pk = sk.public_key();
            let point = pk.to_encoded_point(false);
            return Ok(EphKey { sk, pub_bytes: point.as_bytes().to_vec() });
        }
    }
    Err("生成椭圆曲线密钥失败".into())
}

fn ecdh_shared_x(sk: &p256::SecretKey, peer_pub: &[u8]) -> Result<[u8; 32], String> {
    let peer = p256::PublicKey::from_sec1_bytes(peer_pub).map_err(|_| "对端公钥无效".to_string())?;
    let shared = p256::ecdh::diffie_hellman(sk.to_nonzero_scalar(), peer.as_affine());
    let raw = shared.raw_secret_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(raw.as_slice());
    Ok(out)
}

#[derive(Clone)]
pub struct SessionKeys {
    pub c2s: [u8; 32],
    pub s2c: [u8; 32],
    pub confirm_responder: [u8; 32],
    pub confirm_initiator: [u8; 32],
}

fn derive_keys(
    shared: &[u8; 32],
    code: &str,
    init_pub: &[u8],
    resp_pub: &[u8],
    init_nonce: &[u8],
    resp_nonce: &[u8],
) -> SessionKeys {
    let mut h = Sha256::new();
    h.update(PROTOCOL.as_bytes());
    h.update(init_pub);
    h.update(resp_pub);
    h.update(init_nonce);
    h.update(resp_nonce);
    let transcript = h.finalize();
    let hk = Hkdf::<Sha256>::new(Some(code.as_bytes()), shared);
    let k = |label: &str| -> [u8; 32] {
        let mut info = Vec::with_capacity(label.len() + 32);
        info.extend_from_slice(label.as_bytes());
        info.extend_from_slice(&transcript);
        let mut out = [0u8; 32];
        hk.expand(&info, &mut out).expect("hkdf expand");
        out
    };
    SessionKeys {
        c2s: k("c2s|"),
        s2c: k("s2c|"),
        confirm_responder: k("confirm-r|"),
        confirm_initiator: k("confirm-i|"),
    }
}

/* ------------------------------------------------------------------ AEAD 流 / 重放窗口 */

pub struct AeadStream {
    key: [u8; 32],
    counter: u64,
    next: u64,
    seen: [u32; 32], // 1024 bit
}

impl AeadStream {
    pub fn new(key: [u8; 32]) -> Self {
        Self { key, counter: 0, next: 0, seen: [0; 32] }
    }

    fn fresh(&self, c: u64) -> bool {
        if c >= self.next {
            return true;
        }
        if self.next - c > REPLAY_WINDOW {
            return false;
        }
        let i = (c % REPLAY_WINDOW) as usize;
        (self.seen[i >> 5] & (1u32 << (i & 31))) == 0
    }

    fn accept(&mut self, c: u64) {
        if c >= self.next {
            let skipped = c - self.next;
            if skipped >= REPLAY_WINDOW {
                self.seen = [0; 32];
            } else {
                let mut i = (self.next % REPLAY_WINDOW) as usize;
                for _ in 0..skipped {
                    self.seen[i >> 5] &= !(1u32 << (i & 31));
                    i = (i + 1) % (REPLAY_WINDOW as usize);
                }
            }
            self.next = c + 1;
        }
        let i = (c % REPLAY_WINDOW) as usize;
        self.seen[i >> 5] |= 1u32 << (i & 31);
    }

    pub fn seal(&mut self, pt: &[u8]) -> Vec<u8> {
        let c = self.counter;
        self.counter = self.counter.wrapping_add(1);
        let mut nonce = [0u8; 12];
        nonce[4..12].copy_from_slice(&c.to_be_bytes());
        let cipher = Aes256Gcm::new_from_slice(&self.key).expect("aes key");
        let ct = cipher.encrypt(Nonce::from_slice(&nonce), pt).expect("aes-gcm encrypt");
        let mut out = Vec::with_capacity(12 + ct.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        out
    }

    /// `Ok(None)` = 重放 / 太旧的帧，直接丢弃（不杀会话）。
    pub fn open(&mut self, frame: &[u8]) -> Result<Option<Vec<u8>>, String> {
        if frame.len() < 28 {
            return Err("E2E 帧太短".into());
        }
        let c = u64::from_be_bytes(frame[4..12].try_into().unwrap());
        if !self.fresh(c) {
            return Ok(None);
        }
        let cipher = Aes256Gcm::new_from_slice(&self.key).expect("aes key");
        let pt = cipher
            .decrypt(Nonce::from_slice(&frame[..12]), &frame[12..])
            .map_err(|_| "AEAD 校验失败".to_string())?;
        if !self.fresh(c) {
            return Ok(None);
        }
        self.accept(c);
        Ok(Some(pt))
    }
}

/* ------------------------------------------------------------------ 内层帧 */

pub const MARKER: u8 = 0x00;

/// 屏幕帧（带 JPEG 二进制 payload）。
pub fn encode_screen_frame(seq: u64, w: u32, h: u32, jpeg: &[u8], binary: bool) -> Vec<u8> {
    if binary {
        let header = format!(r#"{{"t":"screen","seq":{seq},"w":{w},"h":{h},"$":"b"}}"#);
        let head = header.as_bytes();
        let mut out = Vec::with_capacity(5 + head.len() + jpeg.len());
        out.push(MARKER);
        out.extend_from_slice(&(head.len() as u32).to_be_bytes());
        out.extend_from_slice(head);
        out.extend_from_slice(jpeg);
        out
    } else {
        let v = serde_json::json!({ "t": "screen", "seq": seq, "w": w, "h": h, "b": b64u_encode(jpeg) });
        serde_json::to_vec(&v).unwrap_or_default()
    }
}

/// 解码对端（手机）发来的内层帧，返回 JSON 值。
pub fn decode_inner_frame(pt: &[u8]) -> Result<serde_json::Value, String> {
    if pt.is_empty() {
        return Err("空内层帧".into());
    }
    if pt[0] == MARKER {
        if pt.len() < 5 {
            return Err("E2E 内层帧头截断".into());
        }
        let head_len = u32::from_be_bytes(pt[1..5].try_into().unwrap()) as usize;
        if 5 + head_len > pt.len() {
            return Err("E2E 内层帧头截断".into());
        }
        let mut v: serde_json::Value =
            serde_json::from_slice(&pt[5..5 + head_len]).map_err(|e| format!("JSON: {e}"))?;
        if let Some(obj) = v.as_object_mut() {
            let field = obj.remove("$").and_then(|x| x.as_str().map(|s| s.to_string()));
            let payload = &pt[5 + head_len..];
            if field.as_deref() == Some("s") {
                obj.insert("s".into(), serde_json::Value::String(String::from_utf8_lossy(payload).into_owned()));
            } else {
                obj.insert("b".into(), serde_json::Value::String(b64u_encode(payload)));
            }
        }
        Ok(v)
    } else {
        let mut v: serde_json::Value = serde_json::from_slice(pt).map_err(|e| format!("JSON: {e}"))?;
        if let Some(obj) = v.as_object_mut() {
            if let Some(bstr) = obj.get("b").and_then(|x| x.as_str()).map(|s| s.to_string()) {
                if let Ok(bytes) = b64u_decode(&bstr) {
                    obj.insert("b".into(), serde_json::Value::String(b64u_encode(&bytes)));
                }
            }
        }
        Ok(v)
    }
}

/* ------------------------------------------------------------------ 会话状态机 */

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    Initiator,
    Responder,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Init,
    AwaitHi,
    AwaitOk,
    Ready,
    Failed,
}

pub struct E2ESession {
    role: Role,
    code: String,
    offer_binary: bool,
    binary: bool,
    eph: Option<EphKey>,
    my_nonce: Vec<u8>,
    keys: Option<SessionKeys>,
    send_stream: Option<AeadStream>,
    recv_stream: Option<AeadStream>,
    state: State,
    fail_reason: Option<String>,
    ready_flag: bool,
    outbox: Vec<serde_json::Value>,
    pending_text: Option<String>,
}

impl E2ESession {
    fn base(role: Role, code: &str) -> Result<Self, String> {
        Ok(Self {
            role,
            code: code.to_string(),
            offer_binary: true,
            binary: false,
            eph: None,
            my_nonce: random_bytes(16)?,
            keys: None,
            send_stream: None,
            recv_stream: None,
            state: State::Init,
            fail_reason: None,
            ready_flag: false,
            outbox: Vec::new(),
            pending_text: None,
        })
    }

    pub fn new_responder(code: &str) -> Result<Self, String> {
        Self::base(Role::Responder, code)
    }

    pub fn new_initiator(code: &str) -> Result<Self, String> {
        Self::base(Role::Initiator, code)
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn is_ready(&self) -> bool {
        self.state == State::Ready
    }

    pub fn fail_reason(&self) -> Option<&str> {
        self.fail_reason.as_deref()
    }

    /// 自上次调用以来是否刚进入 Ready。
    pub fn take_ready(&mut self) -> bool {
        std::mem::replace(&mut self.ready_flag, false)
    }

    fn fail(&mut self, msg: &str) {
        if self.state == State::Failed {
            return;
        }
        self.state = State::Failed;
        self.fail_reason = Some(msg.to_string());
    }

    /// initiator 发起握手，返回要发出去的文本（hi）。
    pub fn start(&mut self) -> Result<Option<String>, String> {
        if self.role != Role::Initiator || self.state != State::Init {
            return Ok(None);
        }
        let eph = gen_ephemeral()?;
        let mut hi = serde_json::json!({
            "t": "hi",
            "epk": b64u_encode(&eph.pub_bytes),
            "n": b64u_encode(&self.my_nonce),
        });
        if self.offer_binary {
            hi["bin"] = serde_json::json!(1);
        }
        hi["k"] = serde_json::json!(pairing_check(&self.code, &self.my_nonce));
        self.eph = Some(eph);
        self.state = State::AwaitHi;
        Ok(Some(hi.to_string()))
    }

    fn mark_ready(&mut self) {
        self.state = State::Ready;
        self.ready_flag = true;
    }

    /// 处理一条文本消息（握手），把需要回复的文本追加进 `out`。
    pub fn on_text(&mut self, text: &str, out: &mut Vec<String>) {
        if self.state == State::Failed {
            return;
        }
        let msg: serde_json::Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(_) => return,
        };
        let t = msg.get("t").and_then(|x| x.as_str()).unwrap_or("");
        let res = match (self.role, t, self.state) {
            (Role::Responder, "hi", State::Init) => self.on_hi(msg),
            (Role::Responder, "ok", State::AwaitOk) => self.on_ok(msg),
            (Role::Initiator, "hi", State::AwaitHi) => self.on_init_hi(msg, out),
            _ => {
                if t == "err" {
                    let message = msg.get("message").and_then(|x| x.as_str()).unwrap_or("unknown").to_string();
                    if self.role == Role::Initiator && message == PAIRING_REPLACED {
                        if let Some(proof) = msg.get("proof").and_then(|x| x.as_str()) {
                            let expected = pairing_proof(&self.code, &self.my_nonce);
                            if let (Ok(a), Ok(b)) = (b64u_decode(proof), b64u_decode(&expected)) {
                                if timing_safe_eq(&a, &b) {
                                    self.fail(PAIRING_REPLACED_ERROR);
                                    return;
                                }
                            }
                        }
                    }
                    self.fail(&format!("对方拒绝握手：{message}"));
                    return;
                }
                Err(format!("握手消息不按预期：{t}"))
            }
        };
        if let Err(e) = res {
            self.fail(&e);
            return;
        }
        if let Some(t) = self.pending_text.take() {
            out.push(t);
        }
    }

    fn on_hi(&mut self, msg: serde_json::Value) -> Result<(), String> {
        let epk = msg.get("epk").and_then(|x| x.as_str()).unwrap_or("");
        let n = msg.get("n").and_then(|x| x.as_str()).unwrap_or("");
        let peer_pub = b64u_decode(epk)?;
        let peer_nonce = b64u_decode(n)?;
        self.binary = self.offer_binary && msg.get("bin").and_then(|x| x.as_i64()) == Some(1);
        let eph = gen_ephemeral()?;
        let shared = ecdh_shared_x(&eph.sk, &peer_pub)?;
        let keys = derive_keys(&shared, &self.code, &peer_pub, &eph.pub_bytes, &peer_nonce, &self.my_nonce);
        let mut hi = serde_json::json!({
            "t": "hi",
            "epk": b64u_encode(&eph.pub_bytes),
            "n": b64u_encode(&self.my_nonce),
            "cr": b64u_encode(&keys.confirm_responder),
        });
        if self.binary {
            hi["bin"] = serde_json::json!(1);
        }
        self.eph = Some(eph);
        self.keys = Some(keys);
        self.state = State::AwaitOk;
        self.pending_text = Some(hi.to_string());
        Ok(())
    }

    fn on_ok(&mut self, msg: serde_json::Value) -> Result<(), String> {
        let ci = msg.get("ci").and_then(|x| x.as_str()).unwrap_or("");
        let got = b64u_decode(ci).unwrap_or_default();
        let keys = self.keys.clone().ok_or_else(|| "缺少会话密钥".to_string())?;
        if !timing_safe_eq(&got, &keys.confirm_initiator) {
            return Err("握手确认校验失败".into());
        }
        self.send_stream = Some(AeadStream::new(keys.s2c));
        self.recv_stream = Some(AeadStream::new(keys.c2s));
        self.mark_ready();
        Ok(())
    }

    fn on_init_hi(&mut self, msg: serde_json::Value, out: &mut Vec<String>) -> Result<(), String> {
        let epk = msg.get("epk").and_then(|x| x.as_str()).unwrap_or("");
        let n = msg.get("n").and_then(|x| x.as_str()).unwrap_or("");
        let peer_pub = b64u_decode(epk)?;
        let peer_nonce = b64u_decode(n)?;
        let my = self.eph.as_ref().ok_or_else(|| "缺少临时密钥".to_string())?;
        self.binary = self.offer_binary && msg.get("bin").and_then(|x| x.as_i64()) == Some(1);
        let shared = ecdh_shared_x(&my.sk, &peer_pub)?;
        let keys = derive_keys(&shared, &self.code, &my.pub_bytes, &peer_pub, &self.my_nonce, &peer_nonce);
        let cr = b64u_decode(msg.get("cr").and_then(|x| x.as_str()).unwrap_or("")).unwrap_or_default();
        if !timing_safe_eq(&cr, &keys.confirm_responder) {
            out.push(serde_json::json!({"t":"err","message":"auth-failed"}).to_string());
            return Err("配对码不对，或有人在中间篡改".into());
        }
        out.push(serde_json::json!({"t":"ok","ci": b64u_encode(&keys.confirm_initiator)}).to_string());
        self.send_stream = Some(AeadStream::new(keys.c2s));
        self.recv_stream = Some(AeadStream::new(keys.s2c));
        self.keys = Some(keys);
        self.mark_ready();
        Ok(())
    }

    /// 发送一条 JSON 控制帧。返回 `Some(sealed)` 表示立即可发；`None` 表示尚未就绪已排队或会话失败。
    pub fn send_value(&mut self, v: &serde_json::Value) -> Option<Vec<u8>> {
        if self.state == State::Failed {
            return None;
        }
        if self.state != State::Ready {
            self.outbox.push(v.clone());
            return None;
        }
        let pt = serde_json::to_vec(v).ok()?;
        self.send_stream.as_mut().map(|s| s.seal(&pt))
    }

    /// 发送屏幕帧（按协商结果选择二进制内层帧或 base64 JSON）。
    pub fn send_screen(&mut self, seq: u64, w: u32, h: u32, jpeg: &[u8]) -> Option<Vec<u8>> {
        if self.state != State::Ready {
            return None;
        }
        let pt = encode_screen_frame(seq, w, h, jpeg, self.binary);
        self.send_stream.as_mut().map(|s| s.seal(&pt))
    }

    /// 就绪后调用：把握手期间排队的控制帧封包并返回。
    pub fn flush_outbox(&mut self) -> Vec<Vec<u8>> {
        let q = std::mem::take(&mut self.outbox);
        let mut out = Vec::new();
        for v in q {
            if let Some(sealed) = self.send_value(&v) {
                out.push(sealed);
            }
        }
        out
    }

    /// 处理一条二进制 AEAD 帧；`Ok(None)` 表示重放帧被丢弃；`Ok(Some(v))` 是解码后的内层控制帧。
    pub fn on_binary(&mut self, data: &[u8]) -> Result<Option<serde_json::Value>, String> {
        if self.state == State::Failed {
            return Ok(None);
        }
        let Some(recv) = self.recv_stream.as_mut() else {
            return Ok(None);
        };
        match recv.open(data)? {
            None => Ok(None),
            Some(pt) => Ok(Some(decode_inner_frame(&pt)?)),
        }
    }

    pub fn fail_with(&mut self, msg: &str) {
        self.fail(msg);
    }
}

// `on_hi` / `on_init_hi` 产生的即时回复文本（由 on_text 统一收集）。
impl E2ESession {
    pub fn take_pending_text(&mut self) -> Option<String> {
        self.pending_text.take()
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn pump_handshake(init: &mut E2ESession, resp: &mut E2ESession) -> Result<(), String> {
        let mut out = Vec::new();
        if let Some(hi) = init.start()? {
            out.push(hi);
        }
        for round in 0..3 {
            let mut next = Vec::new();
            for t in out.drain(..) {
                if round % 2 == 0 {
                    resp.on_text(&t, &mut next);
                } else {
                    init.on_text(&t, &mut next);
                }
            }
            out = next;
            if init.is_ready() && resp.is_ready() {
                return Ok(());
            }
            if init.state() == State::Failed {
                return Err(init.fail_reason().unwrap_or("init failed").to_string());
            }
            if resp.state() == State::Failed {
                return Err(resp.fail_reason().unwrap_or("resp failed").to_string());
            }
        }
        Err("handshake did not finish".into())
    }

    #[test]
    fn handshake_and_frames_both_ways() {
        let code = generate_code().unwrap();
        assert_eq!(code.len(), 22);
        let mut init = E2ESession::new_initiator(&code).unwrap();
        let mut resp = E2ESession::new_responder(&code).unwrap();
        pump_handshake(&mut init, &mut resp).unwrap();
        assert!(init.take_ready());
        assert!(resp.take_ready());

        // initiator -> responder (phone pointer/ping)
        let v = serde_json::json!({"t":"pointer","x":0.5,"y":0.25});
        let sealed = init.send_value(&v).unwrap();
        let got = resp.on_binary(&sealed).unwrap().unwrap();
        assert_eq!(got["t"], "pointer");
        assert_eq!(got["x"], 0.5);

        // replay of same frame is dropped
        assert!(resp.on_binary(&sealed).unwrap().is_none());

        // responder -> initiator: binary screen frame + control
        let screen = resp.send_screen(7, 1600, 900, &[1, 2, 3, 4, 5]).unwrap();
        let got = init.on_binary(&screen).unwrap().unwrap();
        assert_eq!(got["t"], "screen");
        assert_eq!(got["seq"], 7);
        let b = b64u_decode(got["b"].as_str().unwrap()).unwrap();
        assert_eq!(b, vec![1, 2, 3, 4, 5]);

        let st = resp.send_value(&serde_json::json!({"t":"status","level":1})).unwrap();
        let g2 = init.on_binary(&st).unwrap().unwrap();
        assert_eq!(g2["level"], 1);
    }

    #[test]
    fn wrong_code_fails() {
        let code = generate_code().unwrap();
        let bad = generate_code().unwrap();
        let mut init = E2ESession::new_initiator(&bad).unwrap();
        let mut resp = E2ESession::new_responder(&code).unwrap();
        assert!(pump_handshake(&mut init, &mut resp).is_err());
    }

    #[test]
    fn known_vectors() {
        let code = "test-code";
        let nonce = b"0123456789abcdef";
        assert_eq!(pairing_check(code, nonce), b64u_encode(&Sha256::digest(b"pcremote-pairing-check|test-code0123456789abcdef")));
        assert_eq!(routing_token(code).len(), 22);
        assert_eq!(b64u_encode(&routing_token(code).as_bytes().iter().copied().collect::<Vec<_>>()), b64u_encode(routing_token(code).as_bytes()));
    }
}
