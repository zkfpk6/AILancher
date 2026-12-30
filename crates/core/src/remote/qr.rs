//! 极简 QR 码编码器（字节模式，纠错级别 M，版本 1–10）。
//!
//! 只用于把「手机配对链接」画成二维码给 PC Remote App 扫，因此：
//! - 只需字节模式 + ECC M + 版本 1–10（约 200 字节以内足够）；
//! - 输出模块矩阵（供界面按行绘制）与 PNG（供调试/导出）。
//!
//! 实现参考 ISO/IEC 18004 的公开算法结构（find/timing/alignment 图形、
//! BCH 格式信息、GF(256) Reed–Solomon、8 种掩码与罚分）。

/// 各版本纠错级别 M 的数据码字数。
const DATA_CODEWORDS_M: [usize; 10] = [16, 28, 44, 64, 86, 108, 124, 154, 182, 216];
/// 各版本纠错级别 M 的分块结构：(数据码字数, 块数)，最多两组。
const BLOCKS_M: [&[(usize, usize)]; 10] = [
    &[(16, 1)],
    &[(28, 1)],
    &[(44, 1)],
    &[(32, 2)],
    &[(43, 2)],
    &[(27, 4)],
    &[(31, 4)],
    &[(38, 2), (39, 2)],
    &[(36, 3), (37, 2)],
    &[(43, 4), (44, 1)],
];
/// 各版本每块纠错码字数。
const ECC_PER_BLOCK_M: [usize; 10] = [10, 16, 26, 18, 24, 16, 18, 22, 22, 26];
/// 对齐图形中心坐标。
const ALIGN_POS: [&[usize]; 10] = [
    &[],
    &[6, 18],
    &[6, 22],
    &[6, 26],
    &[6, 30],
    &[6, 34],
    &[6, 22, 38],
    &[6, 24, 42],
    &[6, 26, 46],
    &[6, 28, 50],
];

/// 编码结果：模块矩阵（行优先，true = 深色）。
#[derive(Clone, Debug)]
pub struct Qr {
    pub version: usize,
    pub size: usize,
    pub modules: Vec<bool>,
}

impl Qr {
    pub fn dark(&self, row: usize, col: usize) -> bool {
        self.modules[row * self.size + col]
    }

    /// 每一行合并连续的深色模块，返回 (起始列, 长度)，供界面用少量矩形绘制。
    pub fn row_runs(&self) -> Vec<Vec<(usize, usize)>> {
        let mut rows = Vec::with_capacity(self.size);
        for r in 0..self.size {
            let mut runs: Vec<(usize, usize)> = Vec::new();
            let mut c = 0usize;
            while c < self.size {
                if self.dark(r, c) {
                    let start = c;
                    while c < self.size && self.dark(r, c) {
                        c += 1;
                    }
                    runs.push((start, c - start));
                } else {
                    c += 1;
                }
            }
            rows.push(runs);
        }
        rows
    }
}

/// 编码一段文本（自动选最小可用版本，纠错级别 M）。
pub fn encode(text: &str) -> Result<Qr, String> {
    let data = text.as_bytes();
    let mut version = 0usize;
    for v in 1..=10 {
        let count_bits = if v <= 9 { 8 } else { 16 };
        let needed = 4 + count_bits + data.len() * 8;
        if needed <= DATA_CODEWORDS_M[v - 1] * 8 {
            version = v;
            break;
        }
    }
    if version == 0 {
        return Err(format!("内容太长（{} 字节），QR 版本 1–10 放不下", data.len()));
    }
    let bits = build_bitstream(data, version);
    let codewords = interleave(&bits, version);
    let mut m = Matrix::new(version);
    m.draw_function_patterns();
    m.draw_codewords(&codewords);
    let mut best_mask = 0usize;
    let mut best_score = u64::MAX;
    for mask in 0..8 {
        m.apply_mask(mask);
        m.draw_format_bits(mask);
        let score = m.penalty();
        if score < best_score {
            best_score = score;
            best_mask = mask;
        }
        m.apply_mask(mask); // 再异或一次即撤销
    }
    m.apply_mask(best_mask);
    m.draw_format_bits(best_mask);
    m.draw_version_bits();
    Ok(Qr {
        version,
        size: m.size,
        modules: m.modules,
    })
}

/// 生成二维码 PNG（缩放倍数 scale，四周留白 quiet 个模块）。
pub fn encode_png(text: &str, scale: u32, quiet: u32) -> Result<Vec<u8>, String> {
    let qr = encode(text)?;
    let dim = (qr.size as u32 + quiet * 2) * scale;
    let mut buf = vec![255u8; (dim * dim) as usize];
    for r in 0..qr.size {
        for c in 0..qr.size {
            if !qr.dark(r, c) {
                continue;
            }
            let x0 = (c as u32 + quiet) * scale;
            let y0 = (r as u32 + quiet) * scale;
            for y in y0..(y0 + scale) {
                let row = (y * dim) as usize;
                for x in x0..(x0 + scale) {
                    buf[row + x as usize] = 0;
                }
            }
        }
    }
    let img = image::GrayImage::from_raw(dim, dim, buf).ok_or("QR 位图构造失败")?;
    let mut out: Vec<u8> = Vec::new();
    let enc = image::codecs::png::PngEncoder::new(&mut out);
    image::ImageEncoder::write_image(
        enc,
        img.as_raw(),
        dim,
        dim,
        image::ExtendedColorType::L8,
    )
    .map_err(|e| format!("PNG 编码失败：{e}"))?;
    Ok(out)
}

/* ------------------------------------------------------------ 位流与分块 */

fn build_bitstream(data: &[u8], version: usize) -> Vec<u8> {
    let mut bits: Vec<bool> = Vec::new();
    push_bits(&mut bits, 0b0100, 4); // 字节模式
    let count = data.len();
    if version <= 9 {
        push_bits(&mut bits, count as u32, 8);
    } else {
        push_bits(&mut bits, count as u32, 16);
    }
    for b in data {
        push_bits(&mut bits, *b as u32, 8);
    }
    let capacity = DATA_CODEWORDS_M[version - 1] * 8;
    // 结束符最多 4 位
    let term = (capacity - bits.len()).min(4);
    push_bits(&mut bits, 0, term);
    // 补到整字节
    while bits.len() % 8 != 0 {
        bits.push(false);
    }
    let mut bytes: Vec<u8> = bits
        .chunks(8)
        .map(|c| {
            let mut b = 0u8;
            for bit in c {
                b = (b << 1) | u8::from(*bit);
            }
            b
        })
        .collect();
    // 填充码字 0xEC / 0x11 交替
    let mut pad = 0xEC;
    while bytes.len() < DATA_CODEWORDS_M[version - 1] {
        bytes.push(pad);
        pad ^= 0xEC ^ 0x11;
    }
    bytes
}

fn push_bits(out: &mut Vec<bool>, val: u32, len: usize) {
    for i in (0..len).rev() {
        out.push((val >> i) & 1 == 1);
    }
}

/// 分块 → 计算 Reed–Solomon → 交织，返回最终码字序列。
fn interleave(data: &[u8], version: usize) -> Vec<u8> {
    let blocks = BLOCKS_M[version - 1];
    let ec_len = ECC_PER_BLOCK_M[version - 1];
    let divisor = rs_divisor(ec_len);
    let mut data_blocks: Vec<Vec<u8>> = Vec::new();
    let mut ec_blocks: Vec<Vec<u8>> = Vec::new();
    let mut pos = 0usize;
    for &(len, count) in blocks {
        for _ in 0..count {
            let chunk = data[pos..pos + len].to_vec();
            pos += len;
            let ec = rs_remainder(&chunk, &divisor);
            data_blocks.push(chunk);
            ec_blocks.push(ec);
        }
    }
    let max_len = data_blocks.iter().map(|b| b.len()).max().unwrap_or(0);
    let mut out: Vec<u8> = Vec::new();
    for i in 0..max_len {
        for b in &data_blocks {
            if i < b.len() {
                out.push(b[i]);
            }
        }
    }
    for i in 0..ec_len {
        for b in &ec_blocks {
            out.push(b[i]);
        }
    }
    out
}

/* ------------------------------------------------------------ GF(256) Reed–Solomon */

fn gf_mul(mut x: u8, mut y: u8) -> u8 {
    let mut z: u8 = 0;
    for _ in 0..8 {
        if y & 1 != 0 {
            z ^= x;
        }
        let carry = x & 0x80 != 0;
        x <<= 1;
        if carry {
            x ^= 0x1D;
        }
        y >>= 1;
    }
    z
}

/// 生成多项式 ∏(x - α^i)，返回去掉首项的系数（最高次在前）。
fn rs_divisor(degree: usize) -> Vec<u8> {
    let mut result = vec![0u8; degree];
    result[degree - 1] = 1;
    let mut root: u8 = 1;
    for _ in 0..degree {
        for j in 0..degree {
            result[j] = gf_mul(result[j], root);
            if j + 1 < degree {
                result[j] ^= result[j + 1];
            }
        }
        root = gf_mul(root, 0x02);
    }
    result
}

fn rs_remainder(data: &[u8], divisor: &[u8]) -> Vec<u8> {
    let mut result = vec![0u8; divisor.len()];
    for &b in data {
        let factor = b ^ result[0];
        result.remove(0);
        result.push(0);
        for (i, &d) in divisor.iter().enumerate() {
            result[i] ^= gf_mul(d, factor);
        }
    }
    result
}

/* ------------------------------------------------------------ 矩阵与掩码 */

struct Matrix {
    version: usize,
    size: usize,
    modules: Vec<bool>,
    func: Vec<bool>,
}

impl Matrix {
    fn new(version: usize) -> Self {
        let size = version * 4 + 17;
        Self {
            version,
            size,
            modules: vec![false; size * size],
            func: vec![false; size * size],
        }
    }

    fn set(&mut self, row: usize, col: usize, dark: bool) {
        let i = row * self.size + col;
        self.modules[i] = dark;
    }

    fn set_func(&mut self, row: usize, col: usize, dark: bool) {
        let i = row * self.size + col;
        self.modules[i] = dark;
        self.func[i] = true;
    }

    fn draw_function_patterns(&mut self) {
        let size = self.size;
        for i in 0..size {
            self.set_func(6, i, i % 2 == 0);
            self.set_func(i, 6, i % 2 == 0);
        }
        // 三个定位图形（含分隔带，半径 4）
        for &(cx, cy) in &[(3usize, 3usize), (size - 4, 3), (3, size - 4)] {
            for dy in -4i32..=4 {
                for dx in -4i32..=4 {
                    let dist = dx.abs().max(dy.abs());
                    let xx = cx as i32 + dx;
                    let yy = cy as i32 + dy;
                    if xx >= 0 && (xx as usize) < size && yy >= 0 && (yy as usize) < size {
                        self.set_func(yy as usize, xx as usize, dist != 2 && dist != 4);
                    }
                }
            }
        }
        // 对齐图形
        let pos = ALIGN_POS[self.version - 1];
        let n = pos.len();
        for i in 0..n {
            for j in 0..n {
                if (i == 0 && j == 0) || (i == 0 && j == n - 1) || (i == n - 1 && j == 0) {
                    continue;
                }
                let (cx, cy) = (pos[j], pos[i]);
                for dy in -2i32..=2 {
                    for dx in -2i32..=2 {
                        let d = dx.abs().max(dy.abs());
                        self.set_func(
                            (cy as i32 + dy) as usize,
                            (cx as i32 + dx) as usize,
                            d != 1,
                        );
                    }
                }
            }
        }
        // 预留格式信息区域（先用 0 占位）
        self.draw_format_bits(0);
        self.draw_version_bits();
    }

    fn draw_format_bits(&mut self, mask: usize) {
        // 纠错级别 M = 00
        let data = (0b00 << 3) | (mask as u32);
        let mut rem = data;
        for _ in 0..10 {
            rem = (rem << 1) ^ ((rem >> 9) * 0x537);
        }
        let bits = ((data << 10) | rem) ^ 0x5412;
        let bit = |i: u32| (bits >> i) & 1 == 1;
        let size = self.size;
        for i in 0..=5u32 {
            self.set_func(i as usize, 8, bit(i));
        }
        self.set_func(7, 8, bit(6));
        self.set_func(8, 8, bit(7));
        self.set_func(8, 7, bit(8));
        for i in 9..=14u32 {
            self.set_func(8, (14 - i) as usize, bit(i));
        }
        for i in 0..8u32 {
            self.set_func(8, size - 1 - i as usize, bit(i));
        }
        for i in 8..=14u32 {
            self.set_func((size - 15 + i as usize) as usize, 8, bit(i));
        }
        self.set_func(size - 8, 8, true); // 固定深色模块
    }

    fn draw_version_bits(&mut self) {
        if self.version < 7 {
            return;
        }
        let mut rem = self.version as u32;
        for _ in 0..12 {
            rem = (rem << 1) ^ ((rem >> 11) * 0x1F25);
        }
        let bits = ((self.version as u32) << 12) | rem;
        for i in 0..18u32 {
            let bit = (bits >> i) & 1 == 1;
            let a = self.size - 11 + (i as usize) % 3;
            let b = i as usize / 3;
            self.set_func(b, a, bit);
            self.set_func(a, b, bit);
        }
    }

    fn draw_codewords(&mut self, data: &[u8]) {
        let size = self.size;
        let mut i: usize = 0;
        let total_bits = data.len() * 8;
        let mut right = size as i32 - 1;
        while right >= 1 {
            if right == 6 {
                right = 5;
            }
            for vert in 0..size {
                for j in 0..2 {
                    let x = (right - j) as usize;
                    let upward = ((right + 1) & 2) == 0;
                    let y = if upward { size - 1 - vert } else { vert };
                    if !self.func[y * size + x] && i < total_bits {
                        let byte = data[i >> 3];
                        let bit = (byte >> (7 - (i & 7))) & 1 == 1;
                        self.set(y, x, bit);
                        i += 1;
                    }
                }
            }
            right -= 2;
        }
    }

    fn mask_bit(mask: usize, x: usize, y: usize) -> bool {
        match mask {
            0 => (x + y) % 2 == 0,
            1 => y % 2 == 0,
            2 => x % 3 == 0,
            3 => (x + y) % 3 == 0,
            4 => (x / 3 + y / 2) % 2 == 0,
            5 => (x * y) % 2 + (x * y) % 3 == 0,
            6 => ((x * y) % 2 + (x * y) % 3) % 2 == 0,
            _ => ((x + y) % 2 + (x * y) % 3) % 2 == 0,
        }
    }

    fn apply_mask(&mut self, mask: usize) {
        for y in 0..self.size {
            for x in 0..self.size {
                let i = y * self.size + x;
                if self.func[i] {
                    continue;
                }
                if Self::mask_bit(mask, x, y) {
                    self.modules[i] = !self.modules[i];
                }
            }
        }
    }

    fn penalty(&self) -> u64 {
        let size = self.size;
        let get = |r: usize, c: usize| self.modules[r * size + c];
        let mut score: u64 = 0;
        // 规则 1：行/列连续同色 ≥5
        for r in 0..size {
            let mut run = 1usize;
            for c in 1..size {
                if get(r, c) == get(r, c - 1) {
                    run += 1;
                } else {
                    if run >= 5 {
                        score += 3 + (run as u64 - 5);
                    }
                    run = 1;
                }
            }
            if run >= 5 {
                score += 3 + (run as u64 - 5);
            }
        }
        for c in 0..size {
            let mut run = 1usize;
            for r in 1..size {
                if get(r, c) == get(r - 1, c) {
                    run += 1;
                } else {
                    if run >= 5 {
                        score += 3 + (run as u64 - 5);
                    }
                    run = 1;
                }
            }
            if run >= 5 {
                score += 3 + (run as u64 - 5);
            }
        }
        // 规则 2：2×2 同色块
        for r in 0..size - 1 {
            for c in 0..size - 1 {
                let v = get(r, c);
                if v == get(r, c + 1) && v == get(r + 1, c) && v == get(r + 1, c + 1) {
                    score += 3;
                }
            }
        }
        // 规则 3：行/列出现类似定位图形的 1:1:3:1:1 序列（前后 4 个浅色）
        let pat_a: [bool; 11] = [true, false, true, true, true, false, true, false, false, false, false];
        let pat_b: [bool; 11] = [false, false, false, false, true, false, true, true, true, false, true];
        for r in 0..size {
            for c in 0..size.saturating_sub(10) {
                let mut a = true;
                let mut b = true;
                for k in 0..11 {
                    let v = get(r, c + k);
                    if v != pat_a[k] {
                        a = false;
                    }
                    if v != pat_b[k] {
                        b = false;
                    }
                }
                if a {
                    score += 40;
                }
                if b {
                    score += 40;
                }
            }
        }
        for c in 0..size {
            for r in 0..size.saturating_sub(10) {
                let mut a = true;
                let mut b = true;
                for k in 0..11 {
                    let v = get(r + k, c);
                    if v != pat_a[k] {
                        a = false;
                    }
                    if v != pat_b[k] {
                        b = false;
                    }
                }
                if a {
                    score += 40;
                }
                if b {
                    score += 40;
                }
            }
        }
        // 规则 4：深色比例偏离 50%
        let total = size * size;
        let dark = self.modules.iter().filter(|v| **v).count();
        let diff = (dark as i64 * 20 - total as i64 * 10).abs();
        let k = (diff + total as i64 - 1) / total as i64 - 1;
        score += k.max(0) as u64 * 10;
        score
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_link_sized_text() {
        let link = "http://192.168.1.7:51831/#TESTCODEAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let qr = encode(link).expect("encode");
        assert!(qr.version >= 3 && qr.version <= 10, "version={}", qr.version);
        assert_eq!(qr.size, qr.version * 4 + 17);
        // 三个定位图形左上角 7×7 必须是标准图形
        for &(r0, c0) in &[(0, 0), (0, qr.size - 7), (qr.size - 7, 0)] {
            for dy in 0..7 {
                for dx in 0..7 {
                    let expect = dy == 0
                        || dy == 6
                        || dx == 0
                        || dx == 6
                        || (2..=4).contains(&dy) && (2..=4).contains(&dx);
                    assert_eq!(
                        qr.dark(r0 + dy, c0 + dx),
                        expect,
                        "finder at ({r0},{c0}) offset ({dy},{dx})"
                    );
                }
            }
        }
        // 固定深色模块
        assert!(qr.dark(qr.size - 8, 8));
    }

    #[test]
    fn runs_cover_all_dark_modules() {
        let qr = encode("https://relay.example.com/#ABC").expect("encode");
        let runs = qr.row_runs();
        assert_eq!(runs.len(), qr.size);
        let mut dark = 0usize;
        for r in 0..qr.size {
            for &(_c, len) in &runs[r] {
                dark += len;
            }
        }
        assert_eq!(dark, qr.modules.iter().filter(|v| **v).count());
        assert!(dark > qr.size * qr.size / 10);
    }

    #[test]
    fn png_is_png() {
        let png = encode_png("http://10.0.0.5:51820/#x", 6, 4).expect("png");
        assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    }
}
