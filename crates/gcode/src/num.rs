//! Fast number formatting in Bambu Studio's G-code style: fixed decimals,
//! trailing zeros and the leading `0` before the point dropped (`Z.4`,
//! `E-.76`, `X128`). No `format!` in the hot loop.

const POW10: [i64; 7] = [1, 10, 100, 1_000, 10_000, 100_000, 1_000_000];

/// Appends `n / 10^decimals` (an exact fixed-point value).
pub(crate) fn push_fixed_int(out: &mut Vec<u8>, n: i64, decimals: usize) {
    if n == 0 {
        out.push(b'0');
        return;
    }
    let scale = POW10[decimals];
    if n < 0 {
        out.push(b'-');
    }
    let a = n.unsigned_abs();
    let int = a / scale as u64;
    let mut frac = a % scale as u64;
    if int != 0 {
        let mut buf = itoa::Buffer::new();
        out.extend_from_slice(buf.format(int).as_bytes());
    }
    if frac != 0 {
        out.push(b'.');
        let mut digits = decimals;
        while frac.is_multiple_of(10) {
            frac /= 10;
            digits -= 1;
        }
        let mut tmp = [b'0'; 6];
        let mut f = frac;
        for i in (0..digits).rev() {
            tmp[i] = b'0' + (f % 10) as u8;
            f /= 10;
        }
        out.extend_from_slice(&tmp[..digits]);
    }
}

/// Appends `v` rounded to `decimals` (at most 6).
pub(crate) fn push_fixed(out: &mut Vec<u8>, v: f64, decimals: usize) {
    let n = (v * POW10[decimals] as f64).round() as i64;
    push_fixed_int(out, n, decimals);
}

/// Appends a coordinate given in integer nanometres with 3 decimals (µm).
pub(crate) fn push_nm(out: &mut Vec<u8>, nm: i64) {
    let um = if nm >= 0 { (nm + 500) / 1000 } else { (nm - 500) / 1000 };
    push_fixed_int(out, um, 3);
}

/// Appends `v` with a leading zero kept (`0.2`), as in Bambu's comments.
pub(crate) fn push_comment_num(out: &mut Vec<u8>, v: f64, decimals: usize) {
    let start = out.len();
    push_fixed(out, v, decimals);
    if out.get(start) == Some(&b'.') {
        out.insert(start, b'0');
    } else if out.get(start) == Some(&b'-') && out.get(start + 1) == Some(&b'.') {
        out.insert(start + 1, b'0');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(v: f64, d: usize) -> String {
        let mut out = Vec::new();
        push_fixed(&mut out, v, d);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn bambu_style() {
        assert_eq!(f(0.4, 3), ".4");
        assert_eq!(f(-0.76, 5), "-.76");
        assert_eq!(f(128.0, 3), "128");
        assert_eq!(f(131.6644, 3), "131.664");
        assert_eq!(f(0.111_554, 5), ".11155");
        assert_eq!(f(15_476.087_2, 3), "15476.087");
        assert_eq!(f(0.0, 3), "0");
        assert_eq!(f(-0.000_1, 3), "0");
        assert_eq!(f(1.000_04, 3), "1");
        let mut out = Vec::new();
        push_nm(&mut out, 131_664_400);
        out.push(b' ');
        push_nm(&mut out, -1_500);
        assert_eq!(String::from_utf8(out).unwrap(), "131.664 -.002");
        let mut out = Vec::new();
        push_comment_num(&mut out, 0.2, 3);
        assert_eq!(String::from_utf8(out).unwrap(), "0.2");
    }
}
