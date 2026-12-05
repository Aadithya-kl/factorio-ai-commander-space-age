//! 传送带连通性预检（宽松连通）：按行取连续可走区间，同一行间隔 ≤ 地下带跨距的区间相连，
//! 相邻 ≤ 跨距行之间 x 重叠的区间相连（并查集）。等价于逐格双向泛洪：
//! 每步走相邻格或沿直线跳 2..max_dist 格，不管方向与地下带配对。
//!
//! 实现：AVX2 32 字节扫描 + 近距离快返。
//! 运行时检测 AVX2；不支持的 CPU 走等价的便携字扫描和标量尾部扫描（结果逐位一致，见单测）。
//!
//! 地图约定：`map[y*w + x] == 0` 表示可落脚，非 0 表示不可落脚。

// A globally enabled AVX2 makes runtime feature detection constant true and
// allows instructions outside the specialized scanner. Do not ship that build.
#[cfg(all(windows, target_arch = "x86_64", target_feature = "avx2", not(debug_assertions)))]
compile_error!("Windows release must use a baseline CPU; remove global AVX2 flags");

#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

/// 预分配工作缓冲（父指针 + 区间边界 + 每行区间起点），可在多次调用间复用。
#[derive(Default)]
pub struct SpanWork {
    buf: Vec<u32>,
}

impl SpanWork {
    fn ensure(&mut self, n: usize, h: usize) -> &mut [u32] {
        let need = (n + 1) + 2 * (n + 1) + (h + 1);
        if self.buf.len() < need {
            self.buf.resize(need, 0);
        }
        &mut self.buf[..need]
    }
}

#[inline(always)]
fn next_scalar(row: &[u8], mut x: usize, w: usize, nonzero: bool) -> usize {
    while x < w && (row[x] != 0) != nonzero {
        x += 1;
    }
    x
}

/// 8 字节一组的可移植扫描（无 AVX2 时用）。
#[inline(always)]
fn next_swar(row: &[u8], mut x: usize, w: usize, nonzero: bool) -> usize {
    while w - x >= 8 {
        let v = u64::from_le_bytes(row[x..x + 8].try_into().unwrap());
        // 每字节是否非 0：高位 0x80 置位
        let nz = {
            let t = (v & 0x7f7f_7f7f_7f7f_7f7f).wrapping_add(0x7f7f_7f7f_7f7f_7f7f);
            (t | v) & 0x8080_8080_8080_8080
        };
        let hit = if nonzero { nz } else { !nz & 0x8080_8080_8080_8080 };
        if hit != 0 {
            return x + (hit.trailing_zeros() / 8) as usize;
        }
        x += 8;
    }
    next_scalar(row, x, w, nonzero)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn next_avx2(row: *const u8, mut x: u32, w: u32, nonzero: bool) -> u32 {
    let zero = _mm256_setzero_si256();
    let inv: u32 = if nonzero { u32::MAX } else { 0 };
    while w - x >= 32 {
        let v = _mm256_loadu_si256(row.add(x as usize) as *const __m256i);
        let bits = (_mm256_movemask_epi8(_mm256_cmpeq_epi8(v, zero)) as u32) ^ inv;
        if bits != 0 {
            return x + bits.trailing_zeros();
        }
        x += 32;
    }
    while x < w && (*row.add(x as usize) != 0) != nonzero {
        x += 1;
    }
    x
}

#[inline(always)]
fn root(p: &mut [u32], mut id: u32) -> u32 {
    while p[id as usize] != id {
        let up = p[id as usize];
        let up2 = p[up as usize];
        p[id as usize] = up2;
        id = up2;
    }
    id
}

#[inline(always)]
fn unite(p: &mut [u32], a: u32, b: u32) {
    let a = root(p, a);
    let b = root(p, b);
    if a < b {
        p[b as usize] = a;
    } else if b < a {
        p[a as usize] = b;
    }
}

fn has_exit(w: usize, h: usize, map: &[u8], x: usize, y: usize, d: usize) -> bool {
    for k in 1..=d {
        if (x >= k && map[y * w + x - k] == 0)
            || (x + k < w && map[y * w + x + k] == 0)
            || (y >= k && map[(y - k) * w + x] == 0)
            || (y + k < h && map[(y + k) * w + x] == 0)
        {
            return true;
        }
    }
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanMode {
    Avx2,
    Portable,
    Scalar,
}

pub fn best_mode() -> ScanMode {
    #[cfg(target_arch = "x86_64")]
    {
        if std::is_x86_feature_detected!("avx2") {
            return ScanMode::Avx2;
        }
    }
    ScanMode::Portable
}

#[inline(always)]
fn scan(mode: ScanMode, row: &[u8], x: usize, w: usize, nonzero: bool) -> usize {
    match mode {
        #[cfg(target_arch = "x86_64")]
        ScanMode::Avx2 => unsafe { next_avx2(row.as_ptr(), x as u32, w as u32, nonzero) as usize },
        ScanMode::Portable => next_swar(row, x, w, nonzero),
        _ => next_scalar(row, x, w, nonzero),
    }
}

/// 结果：Some(true) 连通、Some(false) 不连通、None 参数非法。
pub fn connected(w: usize, h: usize, map: &[u8], start: usize, goal: usize, jump: usize, quick: bool, work: &mut SpanWork) -> Option<bool> {
    connected_mode(best_mode(), w, h, map, start, goal, jump, quick, work)
}

fn connected_mode(
    mode: ScanMode,
    w: usize,
    h: usize,
    map: &[u8],
    start: usize,
    goal: usize,
    jump: usize,
    quick: bool,
    work: &mut SpanWork,
) -> Option<bool> {
    if w == 0 || h == 0 || w > 1 << 15 || h > 1 << 15 || jump > 256 || map.len() < w * h {
        return None;
    }
    let n = w * h;
    if start >= n || goal >= n {
        return None;
    }
    if start == goal {
        return Some(true);
    }
    let d = jump;
    if d == 0 || map[start] != 0 || map[goal] != 0 {
        return Some(false);
    }
    let (sx, sy, gx, gy) = (start % w, start / w, goal % w, goal / w);
    if quick {
        if sx.abs_diff(gx) <= d && sy.abs_diff(gy) <= d && (map[sy * w + gx] == 0 || map[gy * w + sx] == 0) {
            return Some(true);
        }
        if !has_exit(w, h, map, sx, sy, d) || !has_exit(w, h, map, gx, gy, d) {
            return Some(false);
        }
    }
    let buf = work.ensure(n, h);
    let (parents, rest) = buf.split_at_mut(n + 1);
    let (bounds, rows) = rest.split_at_mut(2 * (n + 1));
    let (mut made, mut source, mut target) = (0u32, 0u32, 0u32);
    for y in 0..h {
        let row = &map[y * w..y * w + w];
        let first = made + 1;
        rows[y] = first;
        let (mut x, mut prior) = (0usize, 0u32);
        while x < w {
            let l = scan(mode, row, x, w, false);
            if l == w {
                break;
            }
            let r = scan(mode, row, l + 1, w, true);
            made += 1;
            let id = made;
            parents[id as usize] = id;
            bounds[2 * id as usize] = l as u32;
            bounds[2 * id as usize + 1] = r as u32;
            if prior != 0 && l - bounds[2 * prior as usize + 1] as usize + 1 <= d {
                unite(parents, prior, id);
            }
            if y == sy && l <= sx && sx < r {
                source = id;
            }
            if y == gy && l <= gx && gx < r {
                target = id;
            }
            prior = id;
            x = r;
        }
        let last = made + 1;
        rows[y + 1] = last;
        for py in y.saturating_sub(d)..y {
            let (mut a, mut b) = (rows[py], first);
            let finish = rows[py + 1];
            while a < finish && b < last {
                let (al, ar) = (bounds[2 * a as usize], bounds[2 * a as usize + 1]);
                let (bl, br) = (bounds[2 * b as usize], bounds[2 * b as usize + 1]);
                if ar <= bl {
                    a += 1;
                    continue;
                }
                if br <= al {
                    b += 1;
                    continue;
                }
                unite(parents, a, b);
                if ar <= br {
                    a += 1;
                }
                if br <= ar {
                    b += 1;
                }
            }
        }
        if source != 0 && target != 0 && root(parents, source) == root(parents, target) {
            return Some(true);
        }
    }
    Some(false)
}

/// 参照实现：逐格双向泛洪，用于差分测试。
pub fn connected_bfs(w: usize, h: usize, map: &[u8], start: usize, goal: usize, jump: usize) -> bool {
    if start == goal {
        return true;
    }
    let n = w * h;
    let mut seen = vec![0u8; n];
    seen[start] = 1;
    seen[goal] = 2;
    let mut todo = [vec![start], vec![goal]];
    let dirs: [(i64, i64); 4] = [(0, -1), (1, 0), (0, 1), (-1, 0)];
    while !todo[0].is_empty() && !todo[1].is_empty() {
        let side = if todo[0].len() <= todo[1].len() { 0 } else { 1 };
        let own = side as u8 + 1;
        let mut nxt = Vec::new();
        for &t in &todo[side] {
            let (x, y) = ((t % w) as i64, (t / w) as i64);
            for (dx, dy) in dirs {
                for k in 1..=jump as i64 {
                    let (xx, yy) = (x + dx * k, y + dy * k);
                    if xx < 0 || yy < 0 || xx >= w as i64 || yy >= h as i64 {
                        break;
                    }
                    let j = yy as usize * w + xx as usize;
                    if seen[j] == own || map[j] != 0 {
                        continue;
                    }
                    if seen[j] != 0 {
                        return true;
                    }
                    seen[j] = own;
                    nxt.push(j);
                }
            }
        }
        todo[side] = nxt;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lcg(seed: &mut u64) -> u64 {
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        *seed >> 33
    }

    #[test]
    fn scan_agrees_on_word_vector_and_tail_boundaries() {
        for w in [0, 1, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 95, 96, 97] {
            for fill in [0, 0x01, 0x80, 0xff] {
                let mut row = vec![fill; w];
                for needle in 0..=w {
                    if needle < w {
                        row[needle] = if fill == 0 { 0x80 } else { 0 };
                    }
                    for x in 0..=w {
                        for nonzero in [false, true] {
                            let expected = next_scalar(&row, x, w, nonzero);
                            for mode in [ScanMode::Portable, best_mode()] {
                                assert_eq!(
                                    scan(mode, &row, x, w, nonzero),
                                    expected,
                                    "mode={mode:?} w={w} x={x} needle={needle} fill={fill} nonzero={nonzero}"
                                );
                            }
                        }
                    }
                    if needle < w {
                        row[needle] = fill;
                    }
                }
            }
        }
    }

    #[test]
    fn differential_random() {
        let mut seed = 3091437u64;
        let mut work = SpanWork::default();
        for case in 0..600 {
            let w = 3 + (lcg(&mut seed) % 70) as usize;
            let h = 3 + (lcg(&mut seed) % 50) as usize;
            let dens = (lcg(&mut seed) % 60) as u64;
            let mut map: Vec<u8> = (0..w * h).map(|_| (lcg(&mut seed) % 100 < dens) as u8).collect();
            let a = (lcg(&mut seed) as usize) % (w * h);
            let b = (lcg(&mut seed) as usize) % (w * h);
            map[a] = 0;
            map[b] = 0;
            let jump = 1 + (lcg(&mut seed) % 6) as usize;
            let want = connected_bfs(w, h, &map, a, b, jump);
            for mode in [ScanMode::Scalar, ScanMode::Portable, best_mode()] {
                for quick in [false, true] {
                    let got = connected_mode(mode, w, h, &map, a, b, jump, quick, &mut work).unwrap();
                    assert_eq!(got, want, "case {} mode {:?} quick {} w{} h{} jump {}", case, mode, quick, w, h, jump);
                }
            }
        }
    }

    #[test]
    fn exhaustive_small() {
        let mut work = SpanWork::default();
        // 4x3 全部 2^12 地图 × 若干起终点
        let (w, h) = (4usize, 3usize);
        for mask in 0u32..(1 << 12) {
            let map: Vec<u8> = (0..12).map(|i| ((mask >> i) & 1) as u8).collect();
            for (a, b) in [(0usize, 11usize), (1, 10), (4, 7), (0, 3)] {
                if map[a] != 0 || map[b] != 0 {
                    continue;
                }
                for jump in 1..=4 {
                    let want = connected_bfs(w, h, &map, a, b, jump);
                    let got = connected(w, h, &map, a, b, jump, true, &mut work).unwrap();
                    assert_eq!(got, want);
                }
            }
        }
    }
}
